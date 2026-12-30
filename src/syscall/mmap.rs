use align_ext::AlignExt;
use alloc::sync::Arc;
use ostd::mm::{PAGE_SIZE, PageFlags};

use crate::{
    error::{Errno, Error, Result},
    process::Process,
    syscall::SyscallReturn,
};

const PROT_READ: usize = 1;
const PROT_WRITE: usize = 2;
const PROT_EXEC: usize = 4;
const MAP_SHARED: u32 = 0x01;
const MAP_PRIVATE: u32 = 0x02;
const MAP_FIXED: u32 = 0x10;
const MAP_ANONYMOUS: u32 = 0x20;

fn align_length(length: usize) -> Result<usize> {
    let aligned = length
        .checked_add(PAGE_SIZE - 1)
        .map(|v| v & !(PAGE_SIZE - 1))
        .ok_or_else(|| Error::new(Errno::ENOMEM))?;
    Ok(aligned)
}

fn flags(protection: usize) -> Result<PageFlags> {
    if protection & !7 != 0 || protection & (PROT_WRITE | PROT_EXEC) == (PROT_WRITE | PROT_EXEC) {
        return Err(Error::new(Errno::EINVAL));
    }
    let mut flags = PageFlags::empty();
    if protection & PROT_READ != 0 {
        flags |= PageFlags::R;
    }
    if protection & PROT_WRITE != 0 {
        flags |= PageFlags::RW;
    }
    if protection & PROT_EXEC != 0 {
        flags |= PageFlags::X;
    }
    Ok(flags)
}

pub fn sys_mmap(
    address: usize,
    length: usize,
    protection: usize,
    options: u32,
    fd: usize,
    offset: usize,
    process: &Arc<Process>,
) -> Result<SyscallReturn> {
    if length == 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    if address % PAGE_SIZE != 0 || offset % PAGE_SIZE != 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    let length = align_length(length)?;
    if length > 512 * 1024 * 1024 {
        return Err(Error::new(Errno::ENOMEM));
    }
    let private = options & MAP_PRIVATE != 0;
    let shared = options & MAP_SHARED != 0;
    if private == shared {
        return Err(Error::new(Errno::EINVAL));
    }
    let fixed = options & MAP_FIXED != 0;
    let anonymous = options & MAP_ANONYMOUS != 0;
    let perms = flags(protection)?;

    if anonymous {
        let start = process.memory_space().anonymous_at(
            address,
            length,
            perms,
            shared,
            fixed,
        )?;
        return Ok(SyscallReturn(start as isize));
    }

    let fd = fd as i32;
    let entry = {
        let table = process.file_table();
        table
            .get(fd)
            .ok_or_else(|| Error::new(Errno::EBADF))?
            .clone_entry()
    };
    if !entry.readable() {
        return Err(Error::new(Errno::EACCES));
    }
    // A writable shared mapping needs a writable descriptor. Private writable
    // mappings are copy-on-write and are allowed on O_RDONLY descriptors.
    if shared && perms.contains(PageFlags::W) && !entry.writable() {
        return Err(Error::new(Errno::EACCES));
    }
    let inode = entry
        .file()
        .as_inode()
        .ok_or_else(|| Error::new(Errno::ENODEV))?;
    let start = process.memory_space().map_file_at(
        address,
        length,
        perms,
        inode,
        offset,
        shared,
        fixed,
    )?;
    Ok(SyscallReturn(start as isize))
}

pub fn sys_munmap(address: usize, length: usize, process: &Arc<Process>) -> Result<SyscallReturn> {
    if address % PAGE_SIZE != 0 || length == 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    let length = align_length(length)?;
    process.memory_space().unmap(address, length)?;
    Ok(SyscallReturn(0))
}

pub fn sys_mprotect(
    address: usize,
    length: usize,
    protection: usize,
    process: &Arc<Process>,
) -> Result<SyscallReturn> {
    if address % PAGE_SIZE != 0 || length > isize::MAX as usize {
        return Err(Error::new(Errno::EINVAL));
    }
    let protection = flags(protection)?;
    if length > 0 {
        process
            .memory_space()
            .protect(address, length.align_up(PAGE_SIZE), protection)?;
    }
    Ok(SyscallReturn(0))
}
