use alloc::{sync::Arc, vec, vec::Vec};
use ostd::{arch::cpu::context::UserContext, mm::{Vaddr, VmWriter}};

use crate::{
    error::{Errno, Error, Result},
    fs::util::PathString,
    mm::MemorySpace,
    process::Process,
    syscall::SyscallReturn,
};

pub(super) fn user_string(space: &MemorySpace, addr: Vaddr, max: usize) -> Result<Vec<u8>> {
    let mut value = Vec::new();
    for index in 0..max {
        let address = addr.checked_add(index).ok_or_else(|| Error::new(Errno::EFAULT))?;
        let byte = space.vm_space().reader(address, 1).and_then(|mut reader| reader.read_val::<u8>())
            .map_err(|_| Error::new(Errno::EFAULT))?;
        if byte == 0 { return Ok(value); }
        value.push(byte);
    }
    Err(Error::new(Errno::ENAMETOOLONG))
}

fn vector(space: &MemorySpace, addr: Vaddr) -> Result<Vec<Vec<u8>>> {
    let mut list = Vec::new();
    if addr == 0 { return Ok(list); }
    for index in 0..64 {
        let slot = addr.checked_add(index * 8).ok_or_else(|| Error::new(Errno::EFAULT))?;
        let pointer = space.vm_space().reader(slot, 8).and_then(|mut reader| reader.read_val::<u64>())
            .map_err(|_| Error::new(Errno::EFAULT))?;
        if pointer == 0 { return Ok(list); }
        list.push(user_string(space, pointer as usize, 1024)?);
    }
    Err(Error::new(Errno::E2BIG))
}

pub fn sys_execve(path: Vaddr, argv: Vaddr, envp: Vaddr, process: &Arc<Process>,
                  context: &mut UserContext) -> Result<SyscallReturn> {
    let space = process.memory_space();
    let path = user_string(&space, path, 256)?;
    let name = core::str::from_utf8(&path).map_err(|_| Error::new(Errno::ENOENT))?;
    let args = vector(&space, argv)?;
    let env = vector(&space, envp)?;
    if let Some(relative) = name.strip_prefix("/ext2/") {
        let root = crate::fs::EXT2_FS.get().ok_or_else(|| Error::new(Errno::ENODEV))?.root_inode();
        let node = PathString::for_user(relative.into(), process.fs.cred).lookup(root)?;
        process.fs.cred.check(node.as_ref(), 1)?;
        let size = node.size()?;
        if size == 0 || size > 12 * 4096 { return Err(Error::new(Errno::ENOEXEC)); }
        let mut raw = vec![0; size];
        if node.read_at(0, VmWriter::from(raw.as_mut_slice()).to_fallible())? != raw.len() {
            return Err(Error::new(Errno::EIO));
        }
        *context = process.exec(&raw, &path, &args, &env)?;
    } else {
        *context = process.exec(crate::progs::lookup_progs(name)?, &path, &args, &env)?;
    }
    let mut table = process.file_table();
    table.release_locks(process.pid(), true);
    table.close_on_exec();
    Ok(SyscallReturn(0))
}
