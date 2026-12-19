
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

    let bytes = super::exec::user_string(&current_process.memory_space(), file_name, 256)?;
    let file_name = core::str::from_utf8(&bytes).map_err(|_| Error::new(Errno::ENOENT))?;
    let create = OpenFlags::from_bits_truncate(flags as u32).contains(OpenFlags::O_CREAT);
    let (root, name) = if let Some(name) = file_name.strip_prefix("/ext2/") {
        if create || flags & 3 != 0 {
            return Err(Error::new(Errno::EROFS));
        }
        (crate::fs::EXT2_FS.get().ok_or_else(|| Error::new(Errno::ENODEV))?.root_inode(), name)
    } else {
        (crate::fs::ROOT.get().unwrap().root_inode(), file_name)
    };
    let mut path = PathString::new(name.to_string());
    if path.is_empty() {
        return Err(Error::new(Errno::EINVAL));
    }
    let open_inode = if create {
        path.create(root.as_ref(), InodeType::File)?
    } else {
        path.lookup(root.as_ref())?
    };
    let file = crate::fs::util::FileInode::new(open_inode);
    let fd = current_process
        .file_table()
        .insert(FileEntry::new(Arc::new(file)));

    Ok(SyscallReturn(fd as _))
}
