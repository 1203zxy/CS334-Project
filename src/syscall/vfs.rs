//! Minimal user-memory copy helpers shared by the process/memory syscalls.

use alloc::sync::Arc;

use ostd::mm::{FallibleVmRead, FallibleVmWrite, VmReader, VmWriter};

use crate::{
    error::{Errno, Error, Result},
    process::Process,
};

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

pub fn read_user_string(
    proc: &Arc<Process>,
    addr: usize,
    max: usize,
) -> Result<alloc::vec::Vec<u8>> {
    let space = proc.memory_space();
    let mut value = alloc::vec::Vec::new();
    while value.len() < max {
        let byte_addr = addr
            .checked_add(value.len())
            .ok_or_else(|| Error::new(Errno::EFAULT))?;
        let mut byte = [0u8; 1];
        let mut reader = space
            .vm_space()
            .reader(byte_addr, 1)
            .map_err(|_| Error::new(Errno::EFAULT))?;
        reader
            .read_fallible(&mut VmWriter::from(&mut byte[..]))
            .map_err(|_| Error::new(Errno::EFAULT))?;
        if byte[0] == 0 {
            return Ok(value);
        }
        value.push(byte[0]);
    }
    Err(Error::new(Errno::ENAMETOOLONG))
}
