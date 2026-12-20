use alloc::sync::Arc;
use log::debug;
use ostd::mm::Vaddr;

use crate::{
    error::{Errno, Error, Result},
    process::Process,
    syscall::SyscallReturn,
};

#[repr(C)]
#[derive(
    Debug,
    Clone,
    Copy,
    zerocopy::FromBytes,
    zerocopy::IntoBytes,
    zerocopy::Immutable,
    zerocopy::KnownLayout,
)]
pub struct IoVec {
    base: Vaddr,
    len: usize,
}

pub fn sys_writev(
    fd: i32,
    io_vec_ptr: Vaddr,
    io_vec_count: usize,
    current_process: &Arc<Process>,
) -> Result<SyscallReturn> {
    debug!(
        "[SYS_WRITEV] Fd: {:?}, vec ptr: {:x?}, vec count: {:?}",
        fd, io_vec_ptr, io_vec_count
    );

    if io_vec_count > 1024 {
        return Err(Error::new(Errno::EINVAL));
    }
    let file = current_process
        .file_table()
        .get(fd)
        .ok_or(Error::new(Errno::EBADF))?
        .file()
        .clone();
    let space = current_process.memory_space();
    let vm = space.vm_space();
    let mut total = 0usize;
    for index in 0..io_vec_count {
        let write_one = || {
            let address = io_vec_ptr
                .checked_add(index * size_of::<IoVec>())
                .ok_or(Error::new(Errno::EFAULT))?;
            let iov: IoVec = vm
                .reader(address, size_of::<IoVec>())
                .and_then(|mut reader| reader.read_val())
                .map_err(|_| Error::new(Errno::EFAULT))?;
            if iov.len > isize::MAX as usize - total {
                return Err(Error::new(Errno::EINVAL));
            }
            let reader = vm
                .reader(iov.base, iov.len)
                .map_err(|_| Error::new(Errno::EFAULT))?;
            file.write(reader).map(|n| (n, iov.len))
        };
        match write_one() {
            Ok((n, len)) => {
                total += n;
                if n < len {
                    break;
                }
            }
            Err(_) if total > 0 => break,
            Err(e) => return Err(e),
        }
    }
    Ok(SyscallReturn(total as _))
}

pub fn sys_write(
    fd: i32,
    buf: Vaddr,
    count: usize,
    current_process: &Arc<Process>,
) -> Result<SyscallReturn> {
    debug!(
        "[SYS_WRITE] Fd: {:?}, buf: {:x?}, count: {:?}",
        fd, buf, count
    );

    let space = current_process.memory_space();
    let reader = space
        .vm_space()
        .reader(buf, count)
        .map_err(|_| Error::new(Errno::EFAULT))?;

    let file = current_process
        .file_table()
        .get(fd)
        .ok_or(Error::new(Errno::EBADF))?
        .file()
        .clone();
    let write_len = file.write(reader)?;

    Ok(SyscallReturn(write_len as _))
}
