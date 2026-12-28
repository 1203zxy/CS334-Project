use alloc::{
    string::{String, ToString},
    sync::Arc,
    vec,
    vec::Vec,
};

use ostd::mm::{FallibleVmRead, FallibleVmWrite, Vaddr, VmReader, VmWriter};

use crate::error::{Errno, Error, Result};
use crate::fs::file_table::{
    O_ACCMODE, O_APPEND, O_CLOEXEC, O_CREAT, O_DIRECTORY, O_EXCL, O_NONBLOCK, O_RDONLY, O_RDWR,
    O_TRUNC, O_WRONLY,
};
use crate::fs::util::FileInode;
use crate::fs::{self, FileLike, Inode, InodeType};
use crate::process::{Credentials, Process};
use crate::syscall::SyscallReturn;

pub const AT_FDCWD: i32 = -100;
const AT_REMOVEDIR: u32 = 0x200;
const AT_SYMLINK_NOFOLLOW: u32 = 0x100;
const AT_EACCESS: u32 = 0x200;

fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}
fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn put_u64(buf: &mut [u8], off: usize, v: u64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}
fn put_i64(buf: &mut [u8], off: usize, v: i64) {
    buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

pub fn copy_to_user(proc: &Arc<Process>, addr: usize, data: &[u8]) -> Result<()> {
    if data.is_empty() {
        return Ok(());
    }
    let space = proc.memory_space();
    let mut writer = space
        .vm_space()
        .writer(addr, data.len())
        .map_err(|_| Error::new(Errno::EFAULT))?;
    writer
        .write_fallible(&mut VmReader::from(data))
        .map_err(|_| Error::new(Errno::EFAULT))?;
    Ok(())
}

pub fn copy_from_user(proc: &Arc<Process>, addr: usize, out: &mut [u8]) -> Result<()> {
    if out.is_empty() {
        return Ok(());
    }
    let space = proc.memory_space();
    let mut reader = space
        .vm_space()
        .reader(addr, out.len())
        .map_err(|_| Error::new(Errno::EFAULT))?;
    reader
        .read_fallible(&mut VmWriter::from(out))
        .map_err(|_| Error::new(Errno::EFAULT))?;
    Ok(())
}

pub fn read_user_string(proc: &Arc<Process>, addr: Vaddr, max: usize) -> Result<String> {
    let bytes = super::exec::user_string(&proc.memory_space(), addr, max)?;
    String::from_utf8(bytes).map_err(|_| Error::new(Errno::ENOENT))
}

pub fn has_perm(inode: &Arc<dyn Inode>, creds: &Credentials, want: u32) -> bool {
    if want == 0 {
        return true;
    }
    if creds.euid == 0 {
        if want & 1 != 0 {
            return inode.typ() == InodeType::Directory || inode.mode() & 0o111 != 0;
        }
        return true;
    }
    let mode = inode.mode();
    let bits = if creds.euid == inode.uid() {
        (mode >> 6) & 7
    } else if creds.egid == inode.gid() {
        (mode >> 3) & 7
    } else {
        mode & 7
    };
    bits & want == want
}

fn join_parts(parts: &[String]) -> String {
    if parts.is_empty() {
        return "/".to_string();
    }
    let mut s = String::from("/");
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            s.push('/');
        }
        s.push_str(p);
    }
    s
}

fn path_parts(proc: &Arc<Process>, dfd: i32, path: &str) -> Result<(Arc<dyn Inode>, Vec<String>)> {
    let creds = proc.credentials();
    if path.starts_with('/') {
        return Ok((fs::root_inode(), fs::tokens(path, "/")));
    }
    if dfd == AT_FDCWD {
        let base = fs::tokens(&proc.cwd(), "/");
        let mut parts = base;
        for c in path.split('/') {
            match c {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                name => parts.push(name.to_string()),
            }
        }
        return Ok((fs::root_inode(), parts));
    }
    let entry = proc
        .file_table()
        .get(dfd)
        .ok_or_else(|| Error::new(Errno::EBADF))?
        .clone_entry();
    let inode = entry
        .file()
        .as_inode()
        .ok_or_else(|| Error::new(Errno::ENOTDIR))?;
    if inode.typ() != InodeType::Directory {
        return Err(Error::new(Errno::ENOTDIR));
    }
    if !has_perm(&inode, &creds, 1) {
        return Err(Error::new(Errno::EACCES));
    }
    let parts = path
        .split('/')
        .filter(|c| !c.is_empty() && *c != ".")
        .map(String::from)
        .collect();
    Ok((inode, parts))
}

fn walk_parent(proc: &Arc<Process>, dfd: i32, path: &str) -> Result<(Arc<dyn Inode>, String)> {
    let creds = proc.credentials();
    let (start, parts) = path_parts(proc, dfd, path)?;
    let Some((name, parents)) = parts.split_last() else {
        return Err(Error::new(Errno::EINVAL));
    };
    let mut cur = start;
    if cur.typ() == InodeType::Directory && !has_perm(&cur, &creds, 1) {
        return Err(Error::new(Errno::EACCES));
    }
    for part in parents {
        let next = cur.lookup(part)?;
        if next.typ() != InodeType::Directory {
            return Err(Error::new(Errno::ENOTDIR));
        }
        if !has_perm(&next, &creds, 1) {
            return Err(Error::new(Errno::EACCES));
        }
        cur = next;
    }
    Ok((cur, name.clone()))
}

pub fn resolve(proc: &Arc<Process>, dfd: i32, path: &str) -> Result<Arc<dyn Inode>> {
    let creds = proc.credentials();
    let (start, parts) = path_parts(proc, dfd, path)?;
    if parts.is_empty() {
        return Ok(start);
    }
    let mut cur = start;
    if cur.typ() == InodeType::Directory && !has_perm(&cur, &creds, 1) {
        return Err(Error::new(Errno::EACCES));
    }
    let len = parts.len();
    for (i, part) in parts.iter().enumerate() {
        let next = cur.lookup(part)?;
        if i + 1 < len {
            if next.typ() != InodeType::Directory {
                return Err(Error::new(Errno::ENOTDIR));
            }
            if !has_perm(&next, &creds, 1) {
                return Err(Error::new(Errno::EACCES));
            }
        }
        cur = next;
    }
    Ok(cur)
}

/// Resolves a path following a trailing symlink, used by execve.
pub fn resolve_exec(proc: &Arc<Process>, dfd: i32, path: &str) -> Result<Arc<dyn Inode>> {
    let inode = resolve(proc, dfd, path)?;
    let creds = proc.credentials();
    if inode.typ() != InodeType::File || !has_perm(&inode, &creds, 1) {
        return Err(Error::new(Errno::EACCES));
    }
    Ok(inode)
}

fn open_access_mask(flags: i32) -> u32 {
    match flags & O_ACCMODE {
        O_RDONLY => 4,
        O_WRONLY => 2,
        _ => 6,
    }
}

pub fn sys_openat(
    dfd: i32,
    file_name: Vaddr,
    flags: usize,
    mode: usize,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let path = read_user_string(proc, file_name, 4096)?;
    if path.is_empty() {
        return Err(Error::new(Errno::ENOENT));
    }
    let flags = flags as i32;
    let acc = flags & O_ACCMODE;
    let create = flags & O_CREAT != 0;
    let excl = flags & O_EXCL != 0;
    let trunc = flags & O_TRUNC != 0;
    let need_dir = flags & O_DIRECTORY != 0;
    let creds = proc.credentials();
    let umask = proc.umask() as u32;

    let parts = path_parts(proc, dfd, &path)?;
    if parts.1.is_empty() {
        let root = parts.0;
        if create && excl {
            return Err(Error::new(Errno::EEXIST));
        }
        if acc != O_RDONLY || trunc {
            return Err(Error::new(Errno::EISDIR));
        }
        let file = FileInode::new(root);
        let fd = proc
            .file_table()
            .insert(crate::fs::file_table::FileEntry::with_flags(
                Arc::new(file),
                flags,
            ));
        return Ok(SyscallReturn(fd as _));
    }

    let (parent, name) = walk_parent(proc, dfd, &path)?;
    let inode = match parent.lookup(&name) {
        Ok(inode) => {
            if create && excl {
                return Err(Error::new(Errno::EEXIST));
            }
            inode
        }
        Err(e) if e.code == Errno::ENOENT && create => {
            if !has_perm(&parent, &creds, 2 | 1) {
                return Err(Error::new(Errno::EACCES));
            }
            let inode = parent.create(&name, InodeType::File)?;
            let _ = inode.chown(Some(creds.euid), Some(creds.egid));
            let _ = inode.chmod((mode as u32) & !umask & 0o7777);
            inode
        }
        Err(e) => return Err(e),
    };

    if need_dir && inode.typ() != InodeType::Directory {
        return Err(Error::new(Errno::ENOTDIR));
    }
    if inode.typ() == InodeType::Directory {
        if acc != O_RDONLY || trunc {
            return Err(Error::new(Errno::EISDIR));
        }
    } else if !has_perm(&inode, &creds, open_access_mask(flags)) {
        return Err(Error::new(Errno::EACCES));
    }
    if trunc && inode.typ() == InodeType::File {
        if !has_perm(&inode, &creds, 2) {
            return Err(Error::new(Errno::EACCES));
        }
        inode.truncate(0)?;
    }

    let file = FileInode::new(inode);
    let fd = proc
        .file_table()
        .insert(crate::fs::file_table::FileEntry::with_flags(
            Arc::new(file),
            flags,
        ));
    Ok(SyscallReturn(fd as _))
}

pub fn sys_close(fd: i32, proc: &Arc<Process>) -> Result<SyscallReturn> {
    proc.file_table()
        .close(fd)
        .map(|_| SyscallReturn(0))
        .ok_or_else(|| Error::new(Errno::EBADF))
}

pub fn sys_read(
    fd: i32,
    buf: Vaddr,
    len: usize,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let (file, flags) = {
        let table = proc.file_table();
        let entry = table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?;
        if !entry.readable() {
            return Err(Error::new(Errno::EBADF));
        }
        (entry.file().clone(), entry.flags())
    };
    let space = {
        let guard = proc.memory_space();
        guard.clone()
    };
    let writer = space
        .vm_space()
        .writer(buf, len)
        .map_err(|_| Error::new(Errno::EFAULT))?;
    let n = file.read_with_flags(writer, flags & O_NONBLOCK != 0)?;
    Ok(SyscallReturn(n as _))
}

pub fn sys_write(
    fd: i32,
    buf: Vaddr,
    len: usize,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let (file, flags) = {
        let table = proc.file_table();
        let entry = table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?;
        if !entry.writable() {
            return Err(Error::new(Errno::EBADF));
        }
        (entry.file().clone(), entry.flags())
    };
    if flags & O_APPEND != 0 {
        if let Some(finode) = file.as_file_inode() {
            finode.set_position(finode.inode().size());
        }
    }
    let space = {
        let guard = proc.memory_space();
        guard.clone()
    };
    let reader = space
        .vm_space()
        .reader(buf, len)
        .map_err(|_| Error::new(Errno::EFAULT))?;
    let n = file.write_with_flags(reader, flags & O_NONBLOCK != 0)?;
    Ok(SyscallReturn(n as _))
}

pub fn sys_writev(
    fd: i32,
    vec_ptr: Vaddr,
    vec_count: usize,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    if vec_count > 1024 {
        return Err(Error::new(Errno::EINVAL));
    }
    let mut total = 0usize;
    for i in 0..vec_count {
        let mut raw = [0u8; 16];
        copy_from_user(proc, vec_ptr + i * 16, &mut raw)?;
        let base = u64::from_le_bytes(raw[0..8].try_into().unwrap()) as usize;
        let len = u64::from_le_bytes(raw[8..16].try_into().unwrap()) as usize;
        if len == 0 {
            continue;
        }
        let ret = sys_write(fd, base, len, proc)?;
        total += ret.0 as usize;
        if (ret.0 as usize) < len {
            break;
        }
    }
    Ok(SyscallReturn(total as _))
}

pub fn sys_readv(
    fd: i32,
    vec_ptr: Vaddr,
    vec_count: usize,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    if vec_count > 1024 {
        return Err(Error::new(Errno::EINVAL));
    }
    let mut total = 0usize;
    for i in 0..vec_count {
        let mut raw = [0u8; 16];
        copy_from_user(proc, vec_ptr + i * 16, &mut raw)?;
        let base = u64::from_le_bytes(raw[0..8].try_into().unwrap()) as usize;
        let len = u64::from_le_bytes(raw[8..16].try_into().unwrap()) as usize;
        if len == 0 {
            continue;
        }
        let ret = sys_read(fd, base, len, proc)?;
        let n = ret.0 as usize;
        total += n;
        if n < len {
            break;
        }
    }
    Ok(SyscallReturn(total as _))
}

pub fn sys_pread64(
    fd: i32,
    buf: Vaddr,
    len: usize,
    offset: usize,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let (file, flags) = {
        let table = proc.file_table();
        let entry = table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?;
        if !entry.readable() {
            return Err(Error::new(Errno::EBADF));
        }
        (entry.file().clone(), entry.flags())
    };
    let save = file.as_file_inode().map(|f| f.position());
    if let Some(f) = file.as_file_inode() {
        f.set_position(offset);
    }
    let space = {
        let guard = proc.memory_space();
        guard.clone()
    };
    let vm = space.vm_space();
    let writer = vm.writer(buf, len).map_err(|_| Error::new(Errno::EFAULT))?;
    let result = file.read_with_flags(writer, flags & O_NONBLOCK != 0);
    if let (Some(pos), Some(f)) = (save, file.as_file_inode()) {
        f.set_position(pos);
    }
    Ok(SyscallReturn(result? as _))
}

pub fn sys_pwrite64(
    fd: i32,
    buf: Vaddr,
    len: usize,
    offset: usize,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let (file, flags) = {
        let table = proc.file_table();
        let entry = table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?;
        if !entry.writable() {
            return Err(Error::new(Errno::EBADF));
        }
        (entry.file().clone(), entry.flags())
    };
    let save = file.as_file_inode().map(|f| f.position());
    if let Some(f) = file.as_file_inode() {
        f.set_position(offset);
    }
    let space = {
        let guard = proc.memory_space();
        guard.clone()
    };
    let vm = space.vm_space();
    let reader = vm.reader(buf, len).map_err(|_| Error::new(Errno::EFAULT))?;
    let result = file.write_with_flags(reader, flags & O_NONBLOCK != 0);
    if let (Some(pos), Some(f)) = (save, file.as_file_inode()) {
        f.set_position(pos);
    }
    Ok(SyscallReturn(result? as _))
}

pub fn sys_lseek(
    fd: i32,
    offset: i64,
    whence: usize,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let entry = {
        let table = proc.file_table();
        table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?.clone_entry()
    };
    let finode = entry
        .file()
        .as_file_inode()
        .ok_or_else(|| Error::new(Errno::ESPIPE))?;
    let current = finode.position() as i64;
    let size = finode.inode().size() as i64;
    let new = match whence {
        0 => offset,
        1 => current + offset,
        2 => size + offset,
        _ => return Err(Error::new(Errno::EINVAL)),
    };
    if new < 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    finode.set_position(new as usize);
    Ok(SyscallReturn(new as _))
}

pub fn sys_dup(fd: i32, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let entry = {
        let table = proc.file_table();
        table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?.clone_entry()
    };
    let new_fd = proc.file_table().insert(entry);
    Ok(SyscallReturn(new_fd as _))
}

pub fn sys_dup3(old: i32, new: i32, flags: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    if old == new {
        return Err(Error::new(Errno::EINVAL));
    }
    let mut entry = {
        let table = proc.file_table();
        table.get(old).ok_or_else(|| Error::new(Errno::EBADF))?.clone_entry()
    };
    entry.set_cloexec(flags & O_CLOEXEC as usize != 0);
    proc.file_table().install(new, entry);
    Ok(SyscallReturn(new as _))
}

pub fn sys_fcntl(fd: i32, cmd: usize, arg: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let mut table = proc.file_table();
    let entry = table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?.clone_entry();
    match cmd {
        0 | 1030 => {
            // F_DUPFD / F_DUPFD_CLOEXEC
            let mut e = entry;
            e.set_cloexec(cmd == 1030);
            e.set_cloexec(cmd == 1030 || (arg & O_CLOEXEC as usize != 0 && false));
            let new_fd = table.insert(e);
            if cmd == 1030 {
                let _ = new_fd;
            }
            Ok(SyscallReturn(new_fd as _))
        }
        1 => Ok(SyscallReturn(entry.is_cloexec() as _)),
        2 => {
            if let Some(e) = table.get_mut(fd) {
                e.set_cloexec(arg != 0);
            }
            Ok(SyscallReturn(0))
        }
        3 => Ok(SyscallReturn(entry.flags() as _)),
        4 => {
            if let Some(e) = table.get_mut(fd) {
                let keep = e.flags() & !(O_APPEND | O_NONBLOCK);
                e.set_flags(keep | ((arg as i32) & (O_APPEND | O_NONBLOCK)));
            }
            Ok(SyscallReturn(0))
        }
        5 | 6 | 7 => Ok(SyscallReturn(0)),
        10 => Ok(SyscallReturn(0)),
        11 => Ok(SyscallReturn(0)),
        _ => Ok(SyscallReturn(0)),
    }
}

pub fn sys_pipe2(fds_ptr: Vaddr, flags: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let (reader, writer) = crate::fs::pipe::Pipe::new_pair();
    let core_flags = (flags as i32) & O_NONBLOCK;
    let mut table = proc.file_table();
    let read_fd = table.insert(crate::fs::file_table::FileEntry::with_flags(
        reader,
        O_RDONLY | core_flags,
    ));
    let write_fd = table.insert(crate::fs::file_table::FileEntry::with_flags(
        writer,
        O_WRONLY | core_flags,
    ));
    drop(table);
    if flags & O_CLOEXEC as usize != 0 {
        let mut table = proc.file_table();
        if let Some(e) = table.get_mut(read_fd) {
            e.set_cloexec(true);
        }
        if let Some(e) = table.get_mut(write_fd) {
            e.set_cloexec(true);
        }
    }
    let mut bytes = [0u8; 8];
    bytes[0..4].copy_from_slice(&(read_fd as i32).to_le_bytes());
    bytes[4..8].copy_from_slice(&(write_fd as i32).to_le_bytes());
    copy_to_user(proc, fds_ptr, &bytes)?;
    Ok(SyscallReturn(0))
}

pub fn sys_mkdirat(dfd: i32, path_addr: Vaddr, mode: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let path = read_user_string(proc, path_addr, 4096)?;
    let _ = path_parts(proc, dfd, &path)?;
    let (parent, name) = walk_parent(proc, dfd, &path)?;
    if parent.lookup(&name).is_ok() {
        return Err(Error::new(Errno::EEXIST));
    }
    let creds = proc.credentials();
    if !has_perm(&parent, &creds, 2 | 1) {
        return Err(Error::new(Errno::EACCES));
    }
    let inode = parent.create(&name, InodeType::Directory)?;
    let _ = inode.chown(Some(creds.euid), Some(creds.egid));
    let _ = inode.chmod((mode as u32) & !(proc.umask() as u32) & 0o7777);
    Ok(SyscallReturn(0))
}

pub fn sys_unlinkat(dfd: i32, path_addr: Vaddr, flags: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let path = read_user_string(proc, path_addr, 4096)?;
    let (parent, name) = walk_parent(proc, dfd, &path)?;
    let inode = parent.lookup(&name)?;
    let creds = proc.credentials();
    if !has_perm(&parent, &creds, 2) && creds.euid != 0 {
        return Err(Error::new(Errno::EACCES));
    }
    if flags as u32 & AT_REMOVEDIR != 0 {
        if inode.typ() != InodeType::Directory {
            return Err(Error::new(Errno::ENOTDIR));
        }
    } else if inode.typ() == InodeType::Directory {
        return Err(Error::new(Errno::EISDIR));
    }
    parent.remove(&name)?;
    Ok(SyscallReturn(0))
}

pub fn sys_renameat(
    olddfd: i32,
    old_addr: Vaddr,
    newdfd: i32,
    new_addr: Vaddr,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let old = read_user_string(proc, old_addr, 4096)?;
    let new = read_user_string(proc, new_addr, 4096)?;
    let (op, on) = walk_parent(proc, olddfd, &old)?;
    let inode = op.lookup(&on)?;
    let (np, nn) = walk_parent(proc, newdfd, &new)?;
    let creds = proc.credentials();
    if !has_perm(&op, &creds, 2 | 1) || !has_perm(&np, &creds, 2 | 1) {
        return Err(Error::new(Errno::EACCES));
    }
    if np.lookup(&nn).is_ok() {
        np.remove(&nn)?;
    }
    let target = np.create(&nn, inode.typ())?;
    let data = fs::read_all(&inode)?;
    fs::write_all(&target, &data)?;
    let _ = target.chmod(inode.mode());
    let _ = target.chown(Some(inode.uid()), Some(inode.gid()));
    op.remove(&on)?;
    Ok(SyscallReturn(0))
}

pub fn sys_ftruncate(fd: i32, len: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let entry = {
        let table = proc.file_table();
        table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?.clone_entry()
    };
    if !entry.writable() {
        return Err(Error::new(Errno::EBADF));
    }
    let inode = entry
        .file()
        .as_inode()
        .ok_or_else(|| Error::new(Errno::EINVAL))?;
    inode.truncate(len)?;
    Ok(SyscallReturn(0))
}

pub fn sys_truncate(path_addr: Vaddr, len: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let path = read_user_string(proc, path_addr, 4096)?;
    let inode = resolve(proc, AT_FDCWD, &path)?;
    let creds = proc.credentials();
    if !has_perm(&inode, &creds, 2) {
        return Err(Error::new(Errno::EACCES));
    }
    inode.truncate(len)?;
    Ok(SyscallReturn(0))
}

pub fn sys_access(dfd: i32, path_addr: Vaddr, mode: usize, flags: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let path = read_user_string(proc, path_addr, 4096)?;
    let inode = resolve(proc, dfd, &path)?;
    let mut creds = proc.credentials();
    if flags as u32 & AT_EACCESS == 0 {
        creds.euid = creds.uid;
        creds.egid = creds.gid;
    }
    if !has_perm(&inode, &creds, mode as u32 & 7) {
        return Err(Error::new(Errno::EACCES));
    }
    Ok(SyscallReturn(0))
}

pub fn sys_chdir(path_addr: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let path = read_user_string(proc, path_addr, 4096)?;
    let inode = resolve(proc, AT_FDCWD, &path)?;
    if inode.typ() != InodeType::Directory {
        return Err(Error::new(Errno::ENOTDIR));
    }
    let parts = fs::tokens(&path, &proc.cwd());
    proc.set_cwd(join_parts(&parts));
    Ok(SyscallReturn(0))
}

pub fn sys_getcwd(buf: Vaddr, size: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let mut cwd = proc.cwd().into_bytes();
    cwd.push(0);
    if size < cwd.len() {
        return Err(Error::new(Errno::ERANGE));
    }
    copy_to_user(proc, buf, &cwd)?;
    Ok(SyscallReturn(cwd.len() as _))
}

pub fn sys_readlinkat(dfd: i32, path_addr: Vaddr, buf: Vaddr, size: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let path = read_user_string(proc, path_addr, 4096)?;
    let inode = resolve(proc, dfd, &path)?;
    if inode.typ() != InodeType::SymbolLink {
        return Err(Error::new(Errno::EINVAL));
    }
    let target = inode.read_link()?;
    let bytes = target.as_bytes();
    let n = bytes.len().min(size);
    copy_to_user(proc, buf, &bytes[..n])?;
    Ok(SyscallReturn(n as _))
}

pub fn sys_umask(mask: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let old = proc.umask();
    proc.set_umask(mask & 0o777);
    Ok(SyscallReturn(old as _))
}

pub fn sys_fchmod(fd: i32, mode: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let entry = {
        let table = proc.file_table();
        table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?.clone_entry()
    };
    let inode = entry.file().as_inode().ok_or_else(|| Error::new(Errno::EBADF))?;
    let creds = proc.credentials();
    if creds.euid != 0 && creds.euid != inode.uid() {
        return Err(Error::new(Errno::EPERM));
    }
    inode.chmod(mode as u32)?;
    Ok(SyscallReturn(0))
}

pub fn sys_fchmodat(dfd: i32, path_addr: Vaddr, mode: usize, _flags: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let path = read_user_string(proc, path_addr, 4096)?;
    let inode = resolve(proc, dfd, &path)?;
    let creds = proc.credentials();
    if creds.euid != 0 && creds.euid != inode.uid() {
        return Err(Error::new(Errno::EPERM));
    }
    inode.chmod(mode as u32)?;
    Ok(SyscallReturn(0))
}

pub fn sys_fchown(fd: i32, uid: usize, gid: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let entry = {
        let table = proc.file_table();
        table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?.clone_entry()
    };
    let inode = entry.file().as_inode().ok_or_else(|| Error::new(Errno::EBADF))?;
    let creds = proc.credentials();
    if creds.euid != 0 && creds.euid != inode.uid() {
        return Err(Error::new(Errno::EPERM));
    }
    let uid = if uid as u32 == u32::MAX { None } else { Some(uid as u32) };
    let gid = if gid as u32 == u32::MAX { None } else { Some(gid as u32) };
    inode.chown(uid, gid)?;
    Ok(SyscallReturn(0))
}

fn stat_bytes(inode: &Arc<dyn Inode>) -> Vec<u8> {
    let mut b = vec![0u8; 128];
    let typ_bits: u32 = match inode.typ() {
        InodeType::File => 0o100000,
        InodeType::Directory => 0o040000,
        InodeType::SymbolLink => 0o120000,
    };
    put_u64(&mut b, 0, 1); // st_dev
    put_u64(&mut b, 8, Arc::as_ptr(inode) as *const () as u64);
    put_u32(&mut b, 16, typ_bits | (inode.mode() & 0o7777));
    put_u32(&mut b, 20, if inode.typ() == InodeType::Directory { 2 } else { 1 });
    put_u32(&mut b, 24, inode.uid());
    put_u32(&mut b, 28, inode.gid());
    put_u64(&mut b, 32, 0);
    put_i64(&mut b, 48, inode.size() as i64);
    put_u32(&mut b, 56, 4096);
    let blocks = (inode.size() as i64 + 511) / 512;
    put_i64(&mut b, 64, blocks);
    b
}

fn stat_for_fd(entry: &crate::fs::file_table::FileEntry) -> Vec<u8> {
    if let Some(inode) = entry.file().as_inode() {
        return stat_bytes(&inode);
    }
    let mut b = vec![0u8; 128];
    put_u64(&mut b, 0, 1);
    put_u32(&mut b, 16, 0o010666);
    put_u32(&mut b, 20, 1);
    put_u32(&mut b, 56, 4096);
    b
}

pub fn sys_fstat(fd: i32, stat_addr: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let entry = {
        let table = proc.file_table();
        table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?.clone_entry()
    };
    let bytes = stat_for_fd(&entry);
    copy_to_user(proc, stat_addr, &bytes)?;
    Ok(SyscallReturn(0))
}

pub fn sys_newfstatat(dfd: i32, path_addr: Vaddr, stat_addr: Vaddr, flags: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let path = read_user_string(proc, path_addr, 4096)?;
    let inode = if path.is_empty() {
        if dfd < 0 {
            return Err(Error::new(Errno::EBADF));
        }
        let table = proc.file_table();
        let e = table.get(dfd).ok_or_else(|| Error::new(Errno::EBADF))?.clone_entry();
        let bytes = stat_for_fd(&e);
        copy_to_user(proc, stat_addr, &bytes)?;
        return Ok(SyscallReturn(0));
    } else {
        resolve(proc, dfd, &path)?
    };
    let _ = flags;
    let bytes = stat_bytes(&inode);
    copy_to_user(proc, stat_addr, &bytes)?;
    Ok(SyscallReturn(0))
}

pub fn sys_statx(dfd: i32, path_addr: Vaddr, flags: usize, _mask: usize, statx_addr: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let path = read_user_string(proc, path_addr, 4096)?;
    let _ = flags;
    let inode = resolve(proc, dfd, &path)?;
    let mut b = vec![0u8; 256];
    put_u32(&mut b, 0, 0x7ff); // basic stats
    put_u32(&mut b, 4, 4096);
    put_u64(&mut b, 8, 0);
    put_u32(&mut b, 16, if inode.typ() == InodeType::Directory { 2 } else { 1 });
    put_u32(&mut b, 20, inode.uid());
    put_u32(&mut b, 24, inode.gid());
    let typ_bits: u16 = match inode.typ() {
        InodeType::File => 0o100000,
        InodeType::Directory => 0o040000,
        InodeType::SymbolLink => 0o120000,
    };
    put_u16(&mut b, 28, typ_bits | (inode.mode() as u16 & 0o7777));
    put_u64(&mut b, 32, Arc::as_ptr(&inode) as *const () as u64);
    put_u64(&mut b, 40, inode.size() as u64);
    put_u64(&mut b, 48, ((inode.size() as u64) + 511) / 512);
    put_u64(&mut b, 56, 0);
    copy_to_user(proc, statx_addr, &b)?;
    Ok(SyscallReturn(0))
}

pub fn sys_getdents64(fd: i32, buf_addr: Vaddr, len: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let entry = {
        let table = proc.file_table();
        table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?.clone_entry()
    };
    let finode = entry
        .file()
        .as_file_inode()
        .ok_or_else(|| Error::new(Errno::ENOTDIR))?;
    let inode = finode.inode();
    if inode.typ() != InodeType::Directory {
        return Err(Error::new(Errno::ENOTDIR));
    }
    let mut entries: Vec<(String, InodeType)> = vec![
        (String::from("."), InodeType::Directory),
        (String::from(".."), InodeType::Directory),
    ];
    entries.extend(inode.readdir()?);
    let mut out = Vec::new();
    let mut pos = finode.position();
    if pos >= entries.len() {
        return Ok(SyscallReturn(0));
    }
    while pos < entries.len() {
        let (name, typ) = &entries[pos];
        let name_bytes = name.as_bytes();
        let reclen = (19 + name_bytes.len() + 1 + 7) & !7;
        if out.len() + reclen > len {
            if out.is_empty() {
                return Err(Error::new(Errno::EINVAL));
            }
            break;
        }
        let mut rec = vec![0u8; reclen];
        put_u64(&mut rec, 0, Arc::as_ptr(inode) as *const () as u64);
        put_i64(&mut rec, 8, (pos + 1) as i64);
        put_u16(&mut rec, 16, reclen as u16);
        rec[18] = match typ {
            InodeType::Directory => 4,
            InodeType::File => 8,
            InodeType::SymbolLink => 10,
        };
        rec[19..19 + name_bytes.len()].copy_from_slice(name_bytes);
        out.extend_from_slice(&rec);
        pos += 1;
    }
    finode.set_position(pos);
    copy_to_user(proc, buf_addr, &out)?;
    Ok(SyscallReturn(out.len() as _))
}

pub fn sys_ioctl(fd: i32, cmd: usize, arg: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let is_stdin = {
        let table = proc.file_table();
        let entry = table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?;
        entry.file().as_inode().is_none()
    };
    let _ = is_stdin;
    match cmd as u32 {
        0x5401 => {
            // TCGETS: provide a zeroed termios so isatty() succeeds.
            let mut buf = vec![0u8; 36];
            put_u32(&mut buf, 0, 0o000_00500);
            copy_to_user(proc, arg, &buf)?;
            Ok(SyscallReturn(0))
        }
        0x5413 => {
            let mut buf = [0u8; 8];
            put_u16(&mut buf, 0, 24);
            put_u16(&mut buf, 2, 80);
            copy_to_user(proc, arg, &buf)?;
            Ok(SyscallReturn(0))
        }
        0x541B => {
            let mut buf = [0u8; 4];
            put_u32(&mut buf, 0, 0);
            copy_to_user(proc, arg, &buf)?;
            Ok(SyscallReturn(0))
        }
        _ => Ok(SyscallReturn(0)),
    }
}

pub fn sys_prctl(option: usize, arg2: usize, arg3: usize, arg4: usize, arg5: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let _ = (arg2, arg3, arg4, arg5);
    if option == 15 {
        // PR_SET_NAME
        let mut name = [0u8; 16];
        let _ = copy_from_user(proc, arg2, &mut name[..15]);
        return Ok(SyscallReturn(0));
    }
    Ok(SyscallReturn(0))
}

pub fn sys_chmod_path(path_addr: Vaddr, mode: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    sys_fchmodat(AT_FDCWD, path_addr, mode, 0, proc)
}

pub fn sys_fstatfs(fd: i32, buf: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    {
        let table = proc.file_table();
        table.get(fd).ok_or_else(|| Error::new(Errno::EBADF))?;
    }
    let mut data = [0u8; 120];
    // f_type = TMPFS_MAGIC, f_bsize = 4096, f_namelen = 255
    put_u64(&mut data, 0, 0x0102_1994);
    put_u64(&mut data, 8, 4096);
    put_u64(&mut data, 32, 0);
    put_u64(&mut data, 64, 1);
    put_u64(&mut data, 104, 255);
    copy_to_user(proc, buf, &data)?;
    Ok(SyscallReturn(0))
}

pub fn sys_fchownat(
    dfd: i32,
    path_addr: Vaddr,
    uid: usize,
    gid: usize,
    flags: usize,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    if flags & !(0x100 | 0x200 | 0x400) != 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    let path = read_user_string(proc, path_addr, 4096)?;
    let inode = resolve(proc, dfd, &path)?;
    let creds = proc.credentials();
    if creds.euid != 0 && creds.euid != inode.uid() {
        return Err(Error::new(Errno::EPERM));
    }
    let uid = if uid == usize::MAX || uid as u32 == u32::MAX { None } else { Some(uid as u32) };
    let gid = if gid == usize::MAX || gid as u32 == u32::MAX { None } else { Some(gid as u32) };
    inode.chown(uid, gid)?;
    Ok(SyscallReturn(0))
}

pub fn sys_openat2(
    dfd: i32,
    path_addr: Vaddr,
    how_addr: Vaddr,
    size: usize,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    if size < 24 {
        return Err(Error::new(Errno::EINVAL));
    }
    let mut raw = [0u8; 24];
    copy_from_user(proc, how_addr, &mut raw)?;
    let flags = u64::from_le_bytes(raw[0..8].try_into().unwrap());
    let mode = u64::from_le_bytes(raw[8..16].try_into().unwrap());
    // 0x10 = O_CREAT, 0x40 = O_EXCL, 0x400 = O_TRUNC, keep it simple by
    // passing the legacy flag word directly to openat.
    sys_openat(dfd, path_addr, flags as usize, mode as usize, proc)
}

pub fn sys_close_range(
    first: i32,
    last: i32,
    flags: u32,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    if first < 0 || last < first {
        return Err(Error::new(Errno::EINVAL));
    }
    if flags & !0x6 != 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    let mut table = proc.file_table();
    let end = last as usize;
    for fd in first as usize..=end {
        if fd >= 4096 {
            break;
        }
        let _ = table.close(fd as i32);
    }
    Ok(SyscallReturn(0))
}

/// Validate the descriptor before treating fsync/fdatasync as a no-op.
/// Real data flushing for the Ext4/block path is handled by the storage layer.
pub fn sys_fsync(fd: i32, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let table = proc.file_table();
    if table.get(fd).is_none() {
        return Err(Error::new(Errno::EBADF));
    }
    Ok(SyscallReturn(0))
}
