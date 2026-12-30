use core::sync::atomic::{AtomicU64, Ordering};

use alloc::{sync::Arc, vec};
use ostd::{mm::Vaddr, timer::Jiffies};

use crate::{
    error::{Errno, Error, Result},
    process::Process,
    syscall::SyscallReturn,
};

static RANDOM_STATE: AtomicU64 = AtomicU64::new(0x9e37_79b9_7f4a_7c15);

fn next_random() -> u64 {
    let mut x = RANDOM_STATE
        .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |x| {
            let mut y = x;
            y ^= y << 13;
            y ^= y >> 7;
            y ^= y << 17;
            Some(y)
        })
        .unwrap_or_else(|x| x);
    x = x.wrapping_add(Jiffies::elapsed().as_u64());
    x ^ (x >> 29)
}

pub fn sys_getrandom(buf: Vaddr, len: usize, flags: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    // GRND_NONBLOCK | GRND_RANDOM | GRND_INSECURE
    if flags & !0x7 != 0 || len > isize::MAX as usize {
        return Err(Error::new(Errno::EINVAL));
    }
    // Fill and copy in bounded chunks so a huge length cannot force a
    // corresponding kernel allocation.
    let mut offset = 0usize;
    let mut data = [0u8; 256];
    while offset < len {
        let take = (len - offset).min(data.len());
        let mut filled = 0usize;
        while filled < take {
            let bytes = next_random().to_le_bytes();
            let n = (take - filled).min(bytes.len());
            data[filled..filled + n].copy_from_slice(&bytes[..n]);
            filled += n;
        }
        let address = buf
            .checked_add(offset)
            .ok_or_else(|| Error::new(Errno::EFAULT))?;
        crate::syscall::vfs::copy_to_user(proc, address, &data[..take])?;
        offset += take;
    }
    Ok(SyscallReturn(len as isize))
}

pub fn sys_time(tloc: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let seconds = Jiffies::elapsed().as_duration().as_secs() as i64;
    if tloc != 0 {
        crate::syscall::vfs::copy_to_user(proc, tloc, &seconds.to_le_bytes())?;
    }
    Ok(SyscallReturn(seconds as isize))
}

pub fn sys_getrusage(who: i32, usage: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    if !(0..=2).contains(&who) {
        return Err(Error::new(Errno::EINVAL));
    }
    if usage != 0 {
        crate::syscall::vfs::copy_to_user(proc, usage, &[0u8; 128])?;
    }
    Ok(SyscallReturn(0))
}

pub fn sys_times(buf: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    if buf != 0 {
        crate::syscall::vfs::copy_to_user(proc, buf, &[0u8; 32])?;
    }
    Ok(SyscallReturn(Jiffies::elapsed().as_u64() as isize))
}

pub fn sys_sysinfo(info: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let mut b = vec![0u8; 112];
    let uptime = Jiffies::elapsed().as_duration().as_secs() as i64;
    b[0..8].copy_from_slice(&uptime.to_le_bytes());
    let total: u64 = 256 * 1024 * 1024;
    let free: u64 = 128 * 1024 * 1024;
    b[32..40].copy_from_slice(&total.to_le_bytes());
    b[40..48].copy_from_slice(&free.to_le_bytes());
    b[80..82].copy_from_slice(&(crate::process::process_count() as u16).to_le_bytes());
    b[104..108].copy_from_slice(&1u32.to_le_bytes());
    crate::syscall::vfs::copy_to_user(proc, info, &b)?;
    Ok(SyscallReturn(0))
}

pub fn sys_sched_getaffinity(_pid: i32, len: usize, mask: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let cpus = ostd::cpu::num_cpus();
    let bits: u64 = if cpus >= 64 { u64::MAX } else { (1u64 << cpus) - 1 };
    let bytes = bits.to_le_bytes();
    let copy_len = len.min(bytes.len());
    if copy_len > 0 {
        crate::syscall::vfs::copy_to_user(proc, mask, &bytes[..copy_len])?;
    }
    Ok(SyscallReturn(bytes.len() as isize))
}

pub fn sys_getrlimit(resource: i32, rlim_ptr: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    if !(0..=15).contains(&resource) || rlim_ptr == 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    let (cur, max) = match resource {
        4 => (1024u64, 4096u64),              // RLIMIT_NOFILE
        3 => (8 * 1024 * 1024, u64::MAX),     // RLIMIT_STACK
        _ => (u64::MAX, u64::MAX),
    };
    let mut b = [0u8; 16];
    b[..8].copy_from_slice(&cur.to_le_bytes());
    b[8..].copy_from_slice(&max.to_le_bytes());
    crate::syscall::vfs::copy_to_user(proc, rlim_ptr, &b)?;
    Ok(SyscallReturn(0))
}

fn read_timespec(proc: &Arc<Process>, addr: Vaddr) -> Result<(i64, i64)> {
    let mut b = [0u8; 16];
    crate::syscall::vfs::copy_from_user(proc, addr, &mut b)?;
    Ok((
        i64::from_le_bytes(b[..8].try_into().unwrap()),
        i64::from_le_bytes(b[8..].try_into().unwrap()),
    ))
}

pub(super) fn sleep_duration(proc: &Arc<Process>, req: Vaddr) -> Result<core::time::Duration> {
    let (sec, nsec) = read_timespec(proc, req)?;
    if sec < 0 || !(0..1_000_000_000).contains(&nsec) {
        return Err(Error::new(Errno::EINVAL));
    }
    Ok(core::time::Duration::new(sec as u64, nsec as u32))
}

pub fn sys_nanosleep(req: Vaddr, rem: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let duration = sleep_duration(proc, req)?;
    let start = Jiffies::elapsed().as_duration();
    while Jiffies::elapsed().as_duration().saturating_sub(start) < duration {
        ostd::task::Task::yield_now();
    }
    if rem != 0 {
        crate::syscall::vfs::copy_to_user(proc, rem, &[0u8; 16])?;
    }
    Ok(SyscallReturn(0))
}

pub fn sys_clock_nanosleep(
    clockid: i32,
    flags: usize,
    req: Vaddr,
    rem: Vaddr,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    if !(0..=1).contains(&clockid) && clockid != 7 {
        return Err(Error::new(Errno::EINVAL));
    }
    let duration = sleep_duration(proc, req)?;
    if flags & 1 != 0 {
        let now = Jiffies::elapsed().as_duration();
        if let Some(wait) = duration.checked_sub(now) {
            let start = Jiffies::elapsed().as_duration();
            while Jiffies::elapsed().as_duration().saturating_sub(start) < wait {
                ostd::task::Task::yield_now();
            }
        }
        return Ok(SyscallReturn(0));
    }
    sys_nanosleep(req, rem, proc)
}

/// Minimal Linux-style semantics for the identity-changing syscalls.
///
/// The course process model keeps a single real/effective UID and GID and
/// does not implement saved IDs or capabilities.  A caller may therefore
/// "set" an ID only if it already matches the current one; attempts to switch
/// to another user fail with EPERM instead of silently claiming success.
/// `setfsuid`/`setfsgid` always return the previous ID, as Linux does when the
/// change is not permitted.
pub fn sys_set_id(
    n: usize,
    args: &[usize; 6],
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let uid = proc.fs.cred.uid;
    let gid = proc.fs.cred.gid;
    let parse = |value: usize| -> Result<Option<u32>> {
        if value > u32::MAX as usize {
            return Err(Error::new(Errno::EINVAL));
        }
        let id = value as u32;
        Ok((id != u32::MAX).then_some(id))
    };
    match n {
        151 => Ok(SyscallReturn(uid as isize)),
        152 => Ok(SyscallReturn(gid as isize)),
        143 | 144 | 145 | 146 | 147 | 149 => {
            let (current, requested) = match n {
                143 => {
                    let real = parse(args[0])?;
                    let effective = parse(args[1])?;
                    (gid, [real, effective])
                }
                144 => (gid, [parse(args[0])?, None]),
                145 => {
                    let real = parse(args[0])?;
                    let effective = parse(args[1])?;
                    (uid, [real, effective])
                }
                146 => (uid, [Some(parse(args[0])?.ok_or_else(|| Error::new(Errno::EINVAL))?), None]),
                147 => (uid, [Some(parse(args[0])?.ok_or_else(|| Error::new(Errno::EINVAL))?), None]),
                149 => (gid, [Some(parse(args[0])?.ok_or_else(|| Error::new(Errno::EINVAL))?), None]),
                _ => unreachable!(),
            };
            for id in requested.into_iter().flatten() {
                if id != current {
                    return Err(Error::new(Errno::EPERM));
                }
            }
            Ok(SyscallReturn(0))
        }
        _ => Err(Error::new(Errno::ENOSYS)),
    }
}
pub fn sys_noop() -> Result<SyscallReturn> {
    Ok(SyscallReturn(0))
}

pub fn sys_enosys() -> Result<SyscallReturn> {
    Err(Error::new(Errno::ENOSYS))
}
