use alloc::{sync::Arc, vec::Vec};
use ostd::{
    arch::cpu::context::UserContext,
    mm::{FallibleVmRead, PAGE_SIZE, Vaddr, VmWriter},
};

use crate::{
    error::{Errno, Error, Result},
    fs::InodeType,
    mm::MemorySpace,
    process::Process,
    syscall::SyscallReturn,
};

pub(super) fn user_string(space: &MemorySpace, addr: Vaddr, max: usize) -> Result<Vec<u8>> {
    let mut value = Vec::new();
    let mut buf = [0u8; 64];
    while value.len() < max {
        let address = addr
            .checked_add(value.len())
            .ok_or(Error::new(Errno::EFAULT))?;
        // A NUL in the last byte of a mapped page must not fault on the next page.
        let n = buf
            .len()
            .min(max - value.len())
            .min(PAGE_SIZE - address % PAGE_SIZE);
        let mut reader = space
            .vm_space()
            .reader(address, n)
            .map_err(|_| Error::new(Errno::EFAULT))?;
        let copied = reader
            .read_fallible(&mut VmWriter::from(&mut buf[..n]))
            .unwrap_or_else(|(_, copied)| copied);
        if let Some(end) = buf[..copied].iter().position(|&b| b == 0) {
            value.extend_from_slice(&buf[..end]);
            return Ok(value);
        }
        if copied < n {
            return Err(Error::new(Errno::EFAULT));
        }
        value.extend_from_slice(&buf[..n]);
    }
    Err(Error::new(Errno::ENAMETOOLONG))
}

fn vector(space: &MemorySpace, addr: Vaddr) -> Result<Vec<Vec<u8>>> {
    let mut list = Vec::new();
    if addr == 0 {
        return Ok(list);
    }
    for index in 0..64 {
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
        list.push(user_string(space, pointer as usize, 1024)?);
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
    let args = vector(&space, argv)?;
    let env = vector(&space, envp)?;
    let (root, parsed) = super::open::resolve_name(process, -100isize as usize, name)?;
    match parsed.lookup(root) {
        Ok(node) => {
            if node.typ() != InodeType::File {
                return Err(Error::new(Errno::EACCES));
            }
            process.fs.cred.check(node.as_ref(), 1)?;
            let size = node.size()?;
            if size == 0 || size > 16 * 1024 * 1024 {
                return Err(Error::new(Errno::ENOEXEC));
            }
            let mut raw = Vec::new();
            raw.try_reserve_exact(size)
                .map_err(|_| Error::new(Errno::ENOMEM))?;
            raw.resize(size, 0);
            if node.read_at(0, VmWriter::from(raw.as_mut_slice()).to_fallible())? != size {
                return Err(Error::new(Errno::EIO));
            }
            *context = process.exec(&raw, &path, &args, &env)?;
        }
        Err(e) if e.code == Errno::ENOENT && !name.contains('/') => {
            *context = process.exec(crate::progs::lookup_progs(name)?, &path, &args, &env)?;
        }
        Err(e) => return Err(e),
    }
    let mut table = process.file_table();
    table.release_locks(process.pid(), true);
    table.close_on_exec();
    Ok(SyscallReturn(0))
}
