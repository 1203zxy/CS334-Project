use alloc::string::ToString;
use alloc::sync::Arc;
use log::debug;
use ostd::mm::Vaddr;

use crate::error::{Errno, Error, Result};
use crate::fs::InodeType;
use crate::fs::file_table::FileEntry;
use crate::fs::util::PathString;
use crate::process::Process;
use crate::syscall::SyscallReturn;

bitflags::bitflags! {
    pub struct OpenFlags: u32 {
        const O_CREAT = 1 << 6;
        const O_EXCL = 1 << 7;
        const O_TRUNC = 1 << 9;
        const O_APPEND = 1 << 10;
        const O_DIRECTORY = 1 << 16;
        const O_CLOEXEC = 1 << 19;
    }
}

pub fn sys_openat(
    dfd: usize,
    file_name: Vaddr,
    flags: usize,
    mode: usize,
    current_process: &Arc<Process>,
) -> Result<SyscallReturn> {
    debug!(
        "[SYS_OPENAT] dfd: {:#x}, file_name: {:#x}, flags: {:#x}, mode: {:#x}",
        dfd, file_name, flags, mode
    );

    let bytes = super::exec::user_string(&current_process.memory_space(), file_name, 4096)?;
    let file_name = core::str::from_utf8(&bytes).map_err(|_| Error::new(Errno::ENOENT))?;
    let access = flags & 3;
    if access == 3 {
        return Err(Error::new(Errno::EINVAL));
    }
    let flags = OpenFlags::from_bits_truncate(flags as u32);
    let create = flags.contains(OpenFlags::O_CREAT);
    let writable = access != 0;
    let truncate = flags.contains(OpenFlags::O_TRUNC);
    let absolute = file_name.starts_with('/');
    let path = file_name.trim_start_matches('/');
    let (root, name) = if absolute && (path == "ext2" || path.starts_with("ext2/")) {
        if create || writable || truncate {
            return Err(Error::new(Errno::EROFS));
        }
        (
            crate::fs::EXT2_FS
                .get()
                .ok_or(Error::new(Errno::ENODEV))?
                .root_inode(),
            &path[4..],
        )
    } else if absolute || dfd as i32 == -100 {
        (crate::fs::ROOT.get().unwrap().root_inode(), file_name)
    } else {
        let table = current_process.file_table();
        let node = table
            .get(dfd as i32)
            .ok_or(Error::new(Errno::EBADF))?
            .file()
            .as_inode()
            .ok_or(Error::new(Errno::ENOTDIR))?;
        if node.typ() != InodeType::Directory {
            return Err(Error::new(Errno::ENOTDIR));
        }
        (node, file_name)
    };
    if create && flags.contains(OpenFlags::O_DIRECTORY) {
        return Err(Error::new(Errno::EINVAL));
    }
    let path = PathString::new(
        if name.is_empty() && absolute {
            "/"
        } else {
            name
        }
        .to_string(),
    );
    // Fail before creating/truncating a file if there is no descriptor available.
    let mut table = current_process.file_table();
    if table.len() >= crate::fs::file_table::MAX_FDS {
        return Err(Error::new(Errno::EMFILE));
    }
    let node = if create {
        match path.create(root.clone(), InodeType::File) {
            Err(e) if e.code == Errno::EEXIST && !flags.contains(OpenFlags::O_EXCL) => {
                path.lookup(root)?
            }
            result => result?,
        }
    } else {
        path.lookup(root)?
    };
    if flags.contains(OpenFlags::O_DIRECTORY) && node.typ() != InodeType::Directory {
        return Err(Error::new(Errno::ENOTDIR));
    }
    if node.typ() == InodeType::Directory && (writable || truncate || create) {
        return Err(Error::new(Errno::EISDIR));
    }
    if truncate {
        node.truncate(0)?;
    }
    let file = crate::fs::util::FileInode::open(
        node,
        access != 1,
        writable,
        flags.contains(OpenFlags::O_APPEND),
    );
    let mut entry = FileEntry::new(Arc::new(file));
    entry.cloexec = flags.contains(OpenFlags::O_CLOEXEC);
    let fd = table.insert(entry)?;
    Ok(SyscallReturn(fd as _))
}
