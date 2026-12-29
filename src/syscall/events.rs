use super::{SyscallReturn, poll, vfs};
use crate::{
    error::{Errno, Error, Result},
    fs::{FileLike, epoll::Epoll, eventfd::EventFd, events, file_table::FileEntry},
    process::Process,
};
use alloc::sync::Arc;

const CLOEXEC: usize = 0x80000;
// RV64 Linux aligns the 64-bit epoll_data union to byte 8.
const EVENT_SIZE: usize = 16;

fn file(proc: &Process, fd: usize) -> Result<Arc<dyn FileLike>> {
    proc.file_table()
        .get(fd as i32)
        .map(|entry| entry.file().clone())
        .ok_or(Error::new(Errno::EBADF))
}

pub fn dispatch(n: usize, args: [usize; 6], proc: &Arc<Process>) -> Result<SyscallReturn> {
    let [a, b, c, d, mask, size] = args;
    if matches!(n, 19 | 20) {
        let flags = if n == 19 { b } else { a };
        let file: Arc<dyn FileLike> = if n == 19 {
            Arc::new(EventFd::new(a as u32, (flags & !CLOEXEC) as u32)?)
        } else {
            if flags & !CLOEXEC != 0 {
                return Err(Error::new(Errno::EINVAL));
            }
            Arc::new(Epoll::new())
        };
        let mut entry = FileEntry::new(file);
        entry.cloexec = flags & CLOEXEC != 0;
        return Ok(SyscallReturn(proc.file_table().insert(entry)? as isize));
    }
    let owner = file(proc, a)?;
    let ep = owner.as_epoll().ok_or(Error::new(Errno::EINVAL))?;
    if n == 21 {
        let target = file(proc, c)?;
        let mut bytes = [0; EVENT_SIZE];
        if b != 2 {
            vfs::copy_from_user(proc, d, &mut bytes)?;
        }
        let interest = u32::from_le_bytes(bytes[..4].try_into().unwrap());
        let data = u64::from_le_bytes(bytes[8..].try_into().unwrap());
        ep.control(b, c as i32, &target, interest, data)?;
        return Ok(SyscallReturn(0));
    }
    if c == 0 || c > i32::MAX as usize / EVENT_SIZE {
        return Err(Error::new(Errno::EINVAL));
    }
    poll::validate_mask(proc, mask, size)?;
    let timeout = if n == 441 {
        poll::read_timespec(proc, d)?
    } else {
        poll::milliseconds(d as i32)
    };
    let count = events::wait(proc, timeout, || {
        ep.collect(c, |index, ready, data| {
            let addr = b
                .checked_add(index * EVENT_SIZE)
                .ok_or(Error::new(Errno::EFAULT))?;
            let mut bytes = [0; EVENT_SIZE];
            bytes[..4].copy_from_slice(&ready.to_le_bytes());
            bytes[8..].copy_from_slice(&data.to_le_bytes());
            vfs::copy_to_user(proc, addr, &bytes)
        })
    })?;
    Ok(SyscallReturn(count.unwrap_or(0) as isize))
}
