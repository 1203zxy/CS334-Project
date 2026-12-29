use alloc::{sync::Arc, vec};
use core::time::Duration;

use ostd::mm::Vaddr;

use crate::{
    error::{Errno, Error, Result},
    fs::{POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT, events, file_table::MAX_FDS},
    process::Process,
    syscall::{SyscallReturn, vfs},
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

pub(super) fn read_timespec(proc: &Arc<Process>, addr: usize) -> Result<Option<Duration>> {
    if addr == 0 {
        Ok(None)
    } else {
        super::misc::sleep_duration(proc, addr).map(Some)
    }
}

pub(super) fn milliseconds(ms: i32) -> Option<Duration> {
    (ms >= 0).then(|| Duration::from_millis(ms as u64))
}

pub(super) fn validate_mask(proc: &Arc<Process>, addr: usize, size: usize) -> Result<()> {
    if addr == 0 {
        return Ok(());
    }
    if size != 8 {
        return Err(Error::new(Errno::EINVAL));
    }
    vfs::copy_from_user(proc, addr, &mut [0; 8])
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

    let ready = events::wait(proc, timeout, || {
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

        Ok((ready > 0).then_some(ready))
    })?;
    vfs::copy_to_user(proc, fds_addr, &fds)?;
    Ok(SyscallReturn(ready.unwrap_or(0) as isize))
}

pub fn sys_ppoll(args: [usize; 6], proc: &Arc<Process>) -> Result<SyscallReturn> {
    let [fds, nfds, timeout, mask, size, _] = args;
    validate_mask(proc, mask, size)?;
    poll_impl(proc, fds, nfds, read_timespec(proc, timeout)?)
}

pub fn sys_poll(fds: Vaddr, nfds: usize, ms: i32, proc: &Arc<Process>) -> Result<SyscallReturn> {
    poll_impl(proc, fds, nfds, milliseconds(ms))
}

pub fn sys_pselect6(args: [usize; 6], proc: &Arc<Process>) -> Result<SyscallReturn> {
    let [nfds, read, write, except, ts, mask] = args;
    if nfds > MAX_FDS {
        return Err(Error::new(Errno::EINVAL));
    }
    if mask != 0 {
        let mut raw = [0; 16];
        vfs::copy_from_user(proc, mask, &mut raw)?;
        validate_mask(
            proc,
            usize::from_le_bytes(raw[..8].try_into().unwrap()),
            usize::from_le_bytes(raw[8..].try_into().unwrap()),
        )?;
    }
    let timeout = read_timespec(proc, ts)?;
    let bytes = nfds.div_ceil(64) * 8;
    let addresses = [read, write, except];
    let mut input = vec![0u8; 3 * bytes];
    let mut output = vec![0u8; 3 * bytes];
    for (i, &addr) in addresses.iter().enumerate() {
        if addr != 0 {
            vfs::copy_from_user(proc, addr, &mut input[i * bytes..(i + 1) * bytes])?;
        }
    }
    const POLLPRI: i16 = 2;
    let masks = [POLLIN | POLLHUP | POLLERR, POLLOUT | POLLERR, POLLPRI];
    let ready = events::wait(proc, timeout, || {
        let table = proc.file_table();
        let mut count = 0;
        for fd in 0..nfds {
            let bit = 1 << (fd % 8);
            let interested = |i: usize| input[i * bytes + fd / 8] & bit != 0;
            let mut requested = 0;
            for (i, &mask) in masks.iter().enumerate() {
                if interested(i) {
                    requested |= mask;
                }
            }
            if requested == 0 {
                continue;
            }
            let entry = table.get(fd as i32).ok_or(Error::new(Errno::EBADF))?;
            let revents = entry.file().poll_ready(requested);
            for (i, &mask) in masks.iter().enumerate() {
                if interested(i) && revents & mask != 0 {
                    output[i * bytes + fd / 8] |= bit;
                    count += 1;
                }
            }
        }
        Ok((count > 0).then_some(count))
    })?;
    for (i, &addr) in addresses.iter().enumerate() {
        if addr != 0 {
            vfs::copy_to_user(proc, addr, &output[i * bytes..(i + 1) * bytes])?;
        }
    }
    Ok(SyscallReturn(ready.unwrap_or(0) as isize))
}
