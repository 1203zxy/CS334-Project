use align_ext::AlignExt;
use alloc::sync::Arc;
use ostd::mm::{PAGE_SIZE, PageFlags};

use crate::{error::{Errno, Error, Result}, process::Process, syscall::SyscallReturn};

fn flags(protection: usize) -> Result<PageFlags> {
    if protection & !7 != 0 || protection & 6 == 6 {
        return Err(Error::new(Errno::EINVAL));
    }
    let mut flags = PageFlags::empty();
    if protection & 1 != 0 { flags |= PageFlags::R; }
    if protection & 2 != 0 { flags |= PageFlags::RW; }
    if protection & 4 != 0 { flags |= PageFlags::X; }
    Ok(flags)
}

pub fn sys_mmap(address: usize, length: usize, protection: usize, options: u32,
                _fd: usize, offset: usize, process: &Arc<Process>) -> Result<SyscallReturn> {
    if length == 0 || length > 16 * 1024 * 1024 || offset != 0 || address % PAGE_SIZE != 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    if options & 0x23 != 0x22 || options & 0x10 != 0 {
        return Err(Error::new(Errno::ENOSYS));
    }
    let start = process.memory_space().anonymous(address, length.align_up(PAGE_SIZE), flags(protection)?)?;
    Ok(SyscallReturn(start as isize))
}

pub fn sys_mprotect(address: usize, length: usize, protection: usize, process: &Arc<Process>)
    -> Result<SyscallReturn> {
    if address % PAGE_SIZE != 0 || length > isize::MAX as usize {
        return Err(Error::new(Errno::EINVAL));
    }
    let protection = flags(protection)?;
    if length > 0 {
        process.memory_space().protect(address, length.align_up(PAGE_SIZE), protection)?;
    }
    Ok(SyscallReturn(0))
}
