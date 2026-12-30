//! RV64 file and identity system calls.
use super::{SyscallReturn, open::resolve};
use crate::{
    error::{Errno, Error, Result},
    fs::{FileLike, Inode, InodeType},
    process::Process,
};
use alloc::sync::Arc;
use core::sync::atomic::Ordering::Relaxed;
use ostd::mm::{FallibleVmWrite, VmReader};

pub(super) fn file(p: &Process, fd: usize) -> Result<Arc<dyn FileLike>> {
    Ok(p.file_table()
        .get(fd as i32)
        .ok_or(Error::new(Errno::EBADF))?
        .file()
        .clone())
}
fn inode(p: &Process, fd: usize) -> Result<Arc<dyn Inode>> {
    file(p, fd)?.as_inode().ok_or(Error::new(Errno::EINVAL))
}
fn lookup(p: &Process, dir: usize, name: usize) -> Result<Arc<dyn Inode>> {
    lookup_at(p, dir, name, 0)
}
const AT_SYMLINK_NOFOLLOW: usize = 0x100;
fn lookup_at(p: &Process, dir: usize, name: usize, flags: usize) -> Result<Arc<dyn Inode>> {
    let (root, path) = resolve(p, dir, name)?;
    path.lookup_final(root, flags & AT_SYMLINK_NOFOLLOW == 0)
}
fn copyout(p: &Process, addr: usize, bytes: &[u8]) -> Result<()> {
    let space = p.memory_space();
    let mut w = space
        .vm_space()
        .writer(addr, bytes.len())
        .map_err(|_| Error::new(Errno::EFAULT))?;
    w.write_fallible(&mut VmReader::from(bytes))
        .map_err(|_| Error::new(Errno::EFAULT))?;
    Ok(())
}
fn chmod(p: &Process, node: Arc<dyn Inode>, mode: usize) -> Result<()> {
    let uid = p.fs.cred.uid;
    if uid != 0 && uid != node.permissions()?.owner.uid {
        return Err(Error::new(Errno::EPERM));
    }
    node.chmod(mode as u32)
}
fn stat_fd(p: &Process, fd: usize, ptr: usize) -> Result<()> {
    use crate::fs::Special;
    let f = file(p, fd)?;
    if let Some(node) = f.as_inode() {
        return stat(p, node, ptr);
    }
    // RV64 stat for objects outside the mounted inode namespace.
    let (dev, ino, mode): (u64, u64, u32) = match f.special() {
        Some(Special::Pipe(n)) => (10, n, 0o010600),
        Some(Special::Socket(n)) => (11, n, 0o140777),
        Some(Special::Anonymous) => (12, 1, 0o600),
        None => return Err(Error::new(Errno::EINVAL)),
    };
    let mut buf = [0u8; 128];
    buf[0..8].copy_from_slice(&dev.to_le_bytes());
    buf[8..16].copy_from_slice(&ino.to_le_bytes());
    buf[16..20].copy_from_slice(&mode.to_le_bytes());
    buf[20..24].copy_from_slice(&1u32.to_le_bytes());
    buf[24..28].copy_from_slice(&p.fs.cred.uid.to_le_bytes());
    buf[28..32].copy_from_slice(&p.fs.cred.gid.to_le_bytes());
    buf[56..60].copy_from_slice(&4096u32.to_le_bytes());
    copyout(p, ptr, &buf)
}

fn stat(p: &Process, node: Arc<dyn Inode>, ptr: usize) -> Result<()> {
    let perm = node.permissions()?;
    let kind = match node.typ() {
        InodeType::File => 0o100000,
        InodeType::Directory => 0o040000,
        InodeType::SymbolLink => 0o120000,
    };
    let meta = node.metadata()?;
    let size = meta.size as u64;
    // asm-generic/stat.h, with zeroed padding.
    let mut buf = [0u8; 128];
    buf[0..8].copy_from_slice(&node.device_id().to_le_bytes());
    buf[8..16].copy_from_slice(&node.ino().to_le_bytes());
    buf[16..20].copy_from_slice(&(kind | perm.mode).to_le_bytes());
    buf[20..24].copy_from_slice(&meta.links.to_le_bytes());
    buf[24..28].copy_from_slice(&perm.owner.uid.to_le_bytes());
    buf[28..32].copy_from_slice(&perm.owner.gid.to_le_bytes());
    buf[48..56].copy_from_slice(&size.to_le_bytes());
    buf[56..60].copy_from_slice(&4096u32.to_le_bytes());
    buf[64..72].copy_from_slice(&meta.sectors.to_le_bytes());
    for (slot, time) in buf[72..120]
        .chunks_exact_mut(16)
        .zip([meta.atime, meta.mtime, meta.ctime])
    {
        slot[..8].copy_from_slice(&time.as_secs().to_le_bytes());
        slot[8..].copy_from_slice(&(time.subsec_nanos() as u64).to_le_bytes());
    }
    copyout(p, ptr, &buf)
}
pub(super) fn dispatch(n: usize, args: [usize; 6], p: &Process) -> Result<SyscallReturn> {
    let [a, b, c, d, e, _] = args;
    let cred = p.fs.cred;
    let invalid = || Error::new(Errno::EINVAL);
    let val = match n {
        17 => {
            let mut node = p.fs.cwd.lock().clone();
            let mut parts = alloc::vec::Vec::new();
            let mut len = 1;
            loop {
                let parent = node.lookup("..")?;
                if Arc::ptr_eq(&parent, &node) {
                    break;
                }
                let mut found = None;
                for (name, typ) in parent.entries()? {
                    if typ == InodeType::Directory && Arc::ptr_eq(&parent.lookup(&name)?, &node) {
                        found = Some(name);
                        break;
                    }
                }
                let name = found.ok_or(Error::new(Errno::ENOENT))?;
                len += name.len() + 1;
                if len > 4096 {
                    return Err(Error::new(Errno::ENAMETOOLONG));
                }
                parts.push(name);
                node = parent;
            }
            parts.reverse();
            let path = alloc::format!("/{}\0", parts.join("/"));
            if path.len() > b {
                return Err(Error::new(Errno::ERANGE));
            }
            copyout(p, a, path.as_bytes())?;
            path.len()
        }
        61 => {
            let f = file(p, a)?;
            let node = f.as_inode().ok_or(Error::new(Errno::ENOTDIR))?;
            let mut list = node.entries()?;
            list.insert(0, ("..".into(), InodeType::Directory));
            list.insert(0, (".".into(), InodeType::Directory));
            let start = f.seek(0, 1)?;
            let mut used = 0usize;
            for (idx, (name, typ)) in list.iter().enumerate().skip(start) {
                // linux_dirent64: ino, next cookie, record length, type and NUL-terminated name.
                let len = (20 + name.len()).next_multiple_of(8);
                if len > c - used {
                    if used == 0 {
                        return Err(invalid());
                    }
                    break;
                }
                let mut buf = alloc::vec![0u8;len];
                buf[..8].copy_from_slice(&node.lookup(name)?.ino().to_le_bytes());
                buf[8..16].copy_from_slice(&((idx + 1) as u64).to_le_bytes());
                buf[16..18].copy_from_slice(&(len as u16).to_le_bytes());
                buf[18] = match typ {
                    InodeType::Directory => 4,
                    InodeType::File => 8,
                    InodeType::SymbolLink => 10,
                };
                buf[19..19 + name.len()].copy_from_slice(name.as_bytes());
                copyout(
                    p,
                    b.checked_add(used).ok_or(Error::new(Errno::EFAULT))?,
                    &buf,
                )?;
                f.seek((idx + 1) as isize, 0)?;
                used += len;
            }
            used
        }
        71 => sendfile(p, a, b, c, d)?,
        67 | 68 => {
            if (d as isize) < 0 {
                return Err(invalid());
            }
            let f = file(p, a)?;
            let node = f.as_inode().ok_or(Error::new(Errno::ESPIPE))?;
            let flags = f.access_flags();
            let space = p.memory_space();
            let fault = |_| Error::new(Errno::EFAULT);
            if n == 67 {
                if flags & 3 == 1 {
                    return Err(Error::new(Errno::EBADF));
                }
                node.read_at(d, space.vm_space().writer(b, c).map_err(fault)?)?
            } else {
                if flags & 3 == 0 {
                    return Err(Error::new(Errno::EBADF));
                }
                let reader = space.vm_space().reader(b, c).map_err(fault)?;
                if flags & crate::fs::util::O_APPEND != 0 {
                    node.append(reader)?.0
                } else {
                    node.write_at(d, reader)?
                }
            }
        }
        23 => p.file_table().dup(a as i32, 0, false)? as usize,
        24 => {
            if c & !0x80000 != 0 {
                return Err(invalid());
            }
            let mut table = p.file_table();
            let old = table.get(b as i32).cloned();
            let fd = table.dup3(a as i32, b as i32, c != 0)?;
            if let Some(entry) = old {
                entry.release_locks(p.pid())
            }
            fd as usize
        }
        25 => match b {
            0 | 1030 => p.file_table().dup(a as i32, c as i32, b == 1030)? as usize,
            1 => {
                p.file_table()
                    .get(a as i32)
                    .ok_or(Error::new(Errno::EBADF))?
                    .cloexec as usize
            }
            2 => {
                p.file_table().set_cloexec(a as i32, c & 1 != 0)?;
                0
            }
            3 => file(p, a)?.access_flags() as usize,
            4 => {
                file(p, a)?.set_status_flags(c as u32)?;
                0
            }
            5..=7 => {
                record_lock(p, a, b, c)?;
                0
            }
            _ => return Err(invalid()),
        },
        34 | 35 => {
            let (root, path) = resolve(p, a, b)?;
            let (parent, name) = path.parent(root)?;
            cred.check(parent.as_ref(), 3)?;
            if n == 34 {
                parent.create_with(name, InodeType::Directory, p.fs.permissions(c))?;
            } else {
                if c != 0 && c != 0x200 {
                    return Err(invalid());
                }
                if path.trailing_slash() && parent.lookup(name)?.typ() != InodeType::Directory {
                    return Err(Error::new(Errno::ENOTDIR));
                }
                parent.unlink(name, c != 0)?;
            }
            0
        }
        38 | 276 => {
            if n == 276 && e != 0 {
                return Err(invalid());
            }
            let (r1, old) = resolve(p, a, b)?;
            let (r2, new) = resolve(p, c, d)?;
            let (src, name) = old.parent(r1)?;
            let (dst, target) = new.parent(r2)?;
            cred.check(src.as_ref(), 3)?;
            cred.check(dst.as_ref(), 3)?;
            if (old.trailing_slash() || new.trailing_slash())
                && src.lookup(name)?.typ() != InodeType::Directory
            {
                return Err(Error::new(Errno::ENOTDIR));
            }
            src.rename(name, dst, target)?;
            0
        }
        45 => {
            if (b as isize) < 0 {
                return Err(invalid());
            }
            let node = lookup(p, -100isize as usize, a)?;
            cred.check(node.as_ref(), 2)?;
            node.truncate(b)?;
            0
        }
        46 => {
            let f = file(p, a)?;
            if (b as isize) < 0 || f.access_flags() & 3 == 0 {
                return Err(invalid());
            }
            f.as_inode().ok_or_else(invalid)?.truncate(b)?;
            0
        }
        48 | 439 => {
            if c & !7 != 0 || (n == 439 && d & !0x300 != 0) {
                return Err(invalid());
            }
            let flags = if n == 439 { d } else { 0 };
            cred.check(lookup_at(p, a, b, flags)?.as_ref(), c as u32)?;
            0
        }
        49 | 50 => {
            let dir = if n == 49 {
                lookup(p, -100isize as usize, a)?
            } else {
                inode(p, a)?
            };
            if dir.typ() != InodeType::Directory {
                return Err(Error::new(Errno::ENOTDIR));
            }
            cred.check(dir.as_ref(), 1)?;
            *p.fs.cwd.lock() = dir;
            0
        }
        52 => {
            chmod(p, inode(p, a)?, b)?;
            0
        }
        53 => {
            chmod(p, lookup(p, a, b)?, c)?;
            0
        }
        62 => file(p, a)?.seek(b as isize, c)?,
        78 => {
            // readlinkat takes a signed int size and never appends a NUL.
            let size = d as i32;
            if size <= 0 {
                return Err(invalid());
            }
            let node = lookup_at(p, a, b, AT_SYMLINK_NOFOLLOW)?;
            if node.typ() != InodeType::SymbolLink {
                return Err(invalid());
            }
            let target = node.read_link()?;
            let len = target.len().min(size as usize);
            copyout(p, c, &target.as_bytes()[..len])?;
            len
        }
        79 | 80 => {
            if n == 80 {
                stat_fd(p, a, b)?
            } else {
                if d & !0x1900 != 0 {
                    return Err(invalid());
                }
                if d & 4096 != 0
                    && super::exec::user_string(&p.memory_space(), b, 4096)?.is_empty()
                {
                    stat_fd(p, a, c)?
                } else {
                    stat(p, lookup_at(p, a, b, d)?, c)?
                }
            }
            0
        }
        82 | 83 => {
            inode(p, a)?.sync(n == 83)?;
            0
        }
        148 | 150 => {
            let id = if n == 148 { cred.uid } else { cred.gid };
            for ptr in [a, b, c] {
                copyout(p, ptr, &id.to_le_bytes())?
            }
            0
        }
        166 => p.fs.mask.swap(a as u32 & 0o777, Relaxed) as usize,
        174 | 175 => cred.uid as usize,
        176 | 177 => cred.gid as usize,
        _ => return Err(Error::new(Errno::ENOSYS)),
    };
    Ok(SyscallReturn(val as isize))
}

// RV64 struct flock has four padding bytes before l_start and after l_pid.
#[repr(C)]
#[derive(
    Clone,
    Copy,
    zerocopy::FromBytes,
    zerocopy::IntoBytes,
    zerocopy::Immutable,
    zerocopy::KnownLayout,
)]
struct Flock {
    kind: i16,
    whence: i16,
    pad: u32,
    start: i64,
    len: i64,
    pid: i32,
    tail: u32,
}

fn record_lock(p: &Process, fd: usize, cmd: usize, addr: usize) -> Result<()> {
    use crate::fs::locks::RangeLock;
    let f = file(p, fd)?;
    let node = f.as_inode().ok_or(Error::new(Errno::EBADF))?;
    let locks = node.locks().ok_or(Error::new(Errno::ENOSYS))?;
    let space = p.memory_space();
    let bad = || Error::new(Errno::EFAULT);
    let invalid = || Error::new(Errno::EINVAL);
    let mut fl: Flock = space
        .vm_space()
        .reader(addr, size_of::<Flock>())
        .and_then(|mut r| r.read_val())
        .map_err(|_| bad())?;
    let query = cmd == 5;
    let unlock = fl.kind == 2;
    if !(0..=2).contains(&fl.kind) || (query && unlock) {
        return Err(invalid());
    }
    let mode = f.access_flags() & 3;
    if !query && ((fl.kind == 1 && mode == 0) || (fl.kind == 0 && mode == 1)) {
        return Err(Error::new(Errno::EBADF));
    }
    let base = match fl.whence {
        0 => 0,
        1 => f.seek(0, 1)? as i64,
        2 => node.size()? as i64,
        _ => return Err(invalid()),
    };
    let pos = base.checked_add(fl.start).ok_or_else(invalid)?;
    let edge = pos.checked_add(fl.len).ok_or_else(invalid)?;
    if pos < 0 || edge < 0 {
        return Err(invalid());
    }
    let request = RangeLock {
        pid: p.pid(),
        start: pos.min(edge) as u64,
        end: if fl.len == 0 {
            u64::MAX
        } else {
            pos.max(edge) as u64
        },
        exclusive: fl.kind == 1,
    };
    let conflict = locks.apply(request, query, unlock, cmd == 7)?;
    if query {
        if let Some(other) = conflict {
            fl.kind = other.exclusive as i16;
            fl.whence = 0;
            fl.pid = other.pid as i32;
            fl.start = other.start as i64;
            fl.len = if other.end == u64::MAX {
                0
            } else {
                (other.end - other.start) as i64
            };
        } else {
            fl.kind = 2
        }
        space
            .vm_space()
            .writer(addr, size_of::<Flock>())
            .and_then(|mut w| w.write_val(&fl))
            .map_err(|_| bad())?;
    }
    Ok(())
}

// A short transfer is legal. Advance only by the bytes accepted by the
// destination, including when a nonblocking socket runs out of buffer space.
fn sendfile(p: &Process, out: usize, input: usize, offset: usize, count: usize) -> Result<usize> {
    let src = file(p, input)?;
    let dst = file(p, out)?;
    if src.access_flags() & 3 == 1 {
        return Err(Error::new(Errno::EBADF));
    }
    if dst.access_flags() & crate::fs::util::O_APPEND != 0 || Arc::ptr_eq(&src, &dst) {
        return Err(Error::new(Errno::EINVAL));
    }
    let node = src.as_inode().ok_or(Error::new(Errno::EINVAL))?;
    let pos = if offset == 0 {
        src.seek(0, 1)?
    } else {
        let mut raw = [0; 8];
        super::vfs::copy_from_user(p, offset, &mut raw)?;
        usize::from_ne_bytes(raw)
    };
    if pos > isize::MAX as usize {
        return Err(Error::new(Errno::EINVAL));
    }
    let mut buf = alloc::vec![0u8; count.min(16384)];
    let n = node.read_at(pos, ostd::mm::VmWriter::from(buf.as_mut_slice()).to_fallible())?;
    if n == 0 {
        return Ok(0);
    }
    let sent = dst.write(VmReader::from(&buf[..n]).to_fallible())?;
    if offset == 0 {
        src.commit_sendfile(pos, pos + sent)?;
    } else {
        super::vfs::copy_to_user(p, offset, &(pos + sent).to_ne_bytes())?;
    }
    Ok(sent)
}
