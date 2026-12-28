use alloc::{sync::Arc, vec::Vec};
use ostd::{
    arch::cpu::context::UserContext,
    mm::Vaddr,
};

use crate::{
    error::{Errno, Error, Result},
    mm::MemorySpace,
    process::Process,
    syscall::SyscallReturn,
};

pub(super) fn user_string(space: &MemorySpace, addr: Vaddr, max: usize) -> Result<Vec<u8>> {
    let mut value = Vec::new();
    for index in 0..max {
        let address = addr
            .checked_add(index)
            .ok_or_else(|| Error::new(Errno::EFAULT))?;
        let byte = space
            .vm_space()
            .reader(address, 1)
            .and_then(|mut reader| reader.read_val::<u8>())
            .map_err(|_| Error::new(Errno::EFAULT))?;
        if byte == 0 {
            return Ok(value);
        }
        value.push(byte);
    }
    Err(Error::new(Errno::ENAMETOOLONG))
}

fn vector(space: &MemorySpace, addr: Vaddr) -> Result<Vec<Vec<u8>>> {
    let mut list = Vec::new();
    if addr == 0 {
        return Ok(list);
    }
    for index in 0..256 {
        let slot = addr
            .checked_add(index * 8)
            .ok_or_else(|| Error::new(Errno::EFAULT))?;
        let pointer = space
            .vm_space()
            .reader(slot, 8)
            .and_then(|mut reader| reader.read_val::<u64>())
            .map_err(|_| Error::new(Errno::EFAULT))?;
        if pointer == 0 {
            return Ok(list);
        }
        list.push(user_string(space, pointer as usize, 4096)?);
    }
    Err(Error::new(Errno::E2BIG))
}

pub fn sys_execve(
    path: Vaddr,
    argv: Vaddr,
    envp: Vaddr,
    process: &Arc<Process>,
    context: &mut UserContext,
) -> Result<SyscallReturn> {
    let space = process.memory_space();
    let path = user_string(&space, path, 4096)?;
    let name = core::str::from_utf8(&path).map_err(|_| Error::new(Errno::ENOENT))?;
    if name.is_empty() {
        return Err(Error::new(Errno::ENOENT));
    }
    let args = vector(&space, argv)?;
    let env = vector(&space, envp)?;

    let inode = crate::syscall::vfs::resolve_exec(process, -100, name)?;
    if inode.typ() != crate::fs::InodeType::File {
        return Err(Error::new(Errno::EACCES));
    }
    if inode.size() == 0 || inode.size() > 64 * 1024 * 1024 {
        return Err(Error::new(Errno::ENOEXEC));
    }
    let raw = crate::fs::read_all(&inode)?;
    *context = process.exec(&raw, &path, &args, &env)?;
    Ok(SyscallReturn(0))
}
