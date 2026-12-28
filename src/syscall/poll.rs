use alloc::{sync::Arc, vec, vec::Vec};
use core::time::Duration;

use ostd::{
    mm::Vaddr,
    task::Task,
    timer::Jiffies,
};

use crate::{
    error::{Errno, Error, Result},
    fs::POLLNVAL,
    process::Process,
    syscall::{vfs, SyscallReturn},
};

const POLLFD_SIZE: usize = 8;
const MAX_POLL_FDS: usize = 4096;

fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

fn write_u16(bytes: &mut [u8], offset: usize, value: u16) {
    let raw = value.to_le_bytes();
    bytes[offset] = raw[0];
    bytes[offset + 1] = raw[1];
}

fn read_timespec(proc: &Arc<Process>, addr: Vaddr) -> Result<Option<Duration>> {
    if addr == 0 {
        return Ok(None);
    }
    let mut raw = [0u8; 16];
    vfs::copy_from_user(proc, addr, &mut raw)?;
    let sec = i64::from_le_bytes(raw[0..8].try_into().unwrap());
    let nsec = i64::from_le_bytes(raw[8..16].try_into().unwrap());
    if sec < 0 || nsec < 0 || nsec >= 1_000_000_000 {
        return Err(Error::new(Errno::EINVAL));
    }
    Ok(Some(Duration::new(sec as u64, nsec as u32)))
}

fn poll_impl(
    proc: &Arc<Process>,
    fds_addr: Vaddr,
    nfds: usize,
    timeout: Option<Duration>,
) -> Result<SyscallReturn> {
    if nfds > MAX_POLL_FDS {
        return Err(Error::new(Errno::EINVAL));
    }

    let mut fds = vec![0u8; nfds * POLLFD_SIZE];
    if nfds > 0 {
        if fds_addr == 0 {
            return Err(Error::new(Errno::EFAULT));
        }
        vfs::copy_from_user(proc, fds_addr, &mut fds)?;
    }

    let start = Jiffies::elapsed().as_duration();
    loop {
        let mut ready = 0usize;
        {
            let table = proc.file_table();
            for index in 0..nfds {
                let base = index * POLLFD_SIZE;
                let fd = read_u32(&fds, base) as i32;
                let events = read_u16(&fds, base + 4) as i16;
                let revents = if fd < 0 {
                    0
                } else {
                    match table.get(fd) {
                        Some(entry) => entry.file().poll_ready(events),
                        None => POLLNVAL,
                    }
                };
                if revents != 0 {
                    ready += 1;
                }
                write_u16(&mut fds, base + 6, revents as u16);
            }
        }

        let timed_out = match timeout {
            Some(duration) => {
                duration.is_zero()
                    || Jiffies::elapsed()
                        .as_duration()
                        .saturating_sub(start)
                        >= duration
            }
            None => false,
        };

        if ready > 0 || timed_out {
            if nfds > 0 {
                vfs::copy_to_user(proc, fds_addr, &fds)?;
            }
            return Ok(SyscallReturn(ready as isize));
        }

        Task::yield_now();
    }
}

pub fn sys_ppoll(
    fds_addr: Vaddr,
    nfds: usize,
    timeout_addr: Vaddr,
    sigmask_addr: Vaddr,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    if sigmask_addr != 0 {
        let mut raw = [0u8; 8];
        vfs::copy_from_user(proc, sigmask_addr, &mut raw)?;
    }
    let timeout = read_timespec(proc, timeout_addr)?;
    poll_impl(proc, fds_addr, nfds, timeout)
}

pub fn sys_poll(fds_addr: Vaddr, nfds: usize, timeout_ms: i32, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let timeout = if timeout_ms < 0 {
        None
    } else {
        Some(Duration::from_millis(timeout_ms as u64))
    };
    poll_impl(proc, fds_addr, nfds, timeout)
}
