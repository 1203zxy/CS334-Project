use core::sync::atomic::{AtomicU64, Ordering};

use alloc::{sync::Arc, vec};
use ostd::{mm::Vaddr, timer::Jiffies};

use crate::{
    error::{Errno, Error, Result},
    process::{Credentials, Process},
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

pub fn sys_getrandom(buf: Vaddr, len: usize, _flags: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let mut data = vec![0u8; len];
    let mut offset = 0;
    while offset < len {
        let word = next_random();
        let bytes = word.to_le_bytes();
        let take = (len - offset).min(8);
        data[offset..offset + take].copy_from_slice(&bytes[..take]);
        offset += take;
    }
    if !data.is_empty() {
        crate::syscall::vfs::copy_to_user(proc, buf, &data)?;
    }
    Ok(SyscallReturn(len as isize))
}

pub fn sys_getuid(proc: &Arc<Process>) -> Result<SyscallReturn> {
    Ok(SyscallReturn(proc.credentials().uid as isize))
}

pub fn sys_geteuid(proc: &Arc<Process>) -> Result<SyscallReturn> {
    Ok(SyscallReturn(proc.credentials().euid as isize))
}

pub fn sys_getgid(proc: &Arc<Process>) -> Result<SyscallReturn> {
    Ok(SyscallReturn(proc.credentials().gid as isize))
}

pub fn sys_getegid(proc: &Arc<Process>) -> Result<SyscallReturn> {
    Ok(SyscallReturn(proc.credentials().egid as isize))
}

pub fn sys_getresuid(
    ruid_ptr: Vaddr,
    euid_ptr: Vaddr,
    suid_ptr: Vaddr,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let creds = proc.credentials();
    for (ptr, value) in [
        (ruid_ptr, creds.uid),
        (euid_ptr, creds.euid),
        (suid_ptr, creds.suid),
    ] {
        if ptr != 0 {
            crate::syscall::vfs::copy_to_user(proc, ptr, &value.to_le_bytes())?;
        }
    }
    Ok(SyscallReturn(0))
}

pub fn sys_getresgid(
    rgid_ptr: Vaddr,
    egid_ptr: Vaddr,
    sgid_ptr: Vaddr,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let creds = proc.credentials();
    for (ptr, value) in [
        (rgid_ptr, creds.gid),
        (egid_ptr, creds.egid),
        (sgid_ptr, creds.sgid),
    ] {
        if ptr != 0 {
            crate::syscall::vfs::copy_to_user(proc, ptr, &value.to_le_bytes())?;
        }
    }
    Ok(SyscallReturn(0))
}

fn id_from_arg(arg: usize) -> Option<u32> {
    let id = arg as u32;
    if id == u32::MAX { None } else { Some(id) }
}

fn set_user_ids(
    proc: &Arc<Process>,
    ruid: Option<u32>,
    euid: Option<u32>,
    suid: Option<u32>,
) -> Result<SyscallReturn> {
    let mut creds = proc.credentials();
    let old = creds.clone();
    let allowed = creds.euid == 0
        || [ruid, euid, suid]
            .iter()
            .flatten()
            .all(|&id| id == old.uid || id == old.euid || id == old.suid);
    if !allowed {
        return Err(Error::new(Errno::EPERM));
    }
    if let Some(id) = ruid {
        creds.uid = id;
    }
    if let Some(id) = euid {
        creds.euid = id;
    }
    if let Some(id) = suid {
        creds.suid = id;
    }
    proc.set_credentials(creds);
    Ok(SyscallReturn(0))
}

fn set_group_ids(
    proc: &Arc<Process>,
    rgid: Option<u32>,
    egid: Option<u32>,
    sgid: Option<u32>,
) -> Result<SyscallReturn> {
    let mut creds = proc.credentials();
    let old = creds.clone();
    let allowed = creds.euid == 0
        || [rgid, egid, sgid]
            .iter()
            .flatten()
            .all(|&id| id == old.gid || id == old.egid || id == old.sgid);
    if !allowed {
        return Err(Error::new(Errno::EPERM));
    }
    if let Some(id) = rgid {
        creds.gid = id;
    }
    if let Some(id) = egid {
        creds.egid = id;
    }
    if let Some(id) = sgid {
        creds.sgid = id;
    }
    proc.set_credentials(creds);
    Ok(SyscallReturn(0))
}

pub fn sys_setresuid(ruid: usize, euid: usize, suid: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    set_user_ids(proc, id_from_arg(ruid), id_from_arg(euid), id_from_arg(suid))
}

pub fn sys_setresgid(rgid: usize, egid: usize, sgid: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    set_group_ids(proc, id_from_arg(rgid), id_from_arg(egid), id_from_arg(sgid))
}

pub fn sys_setuid(uid: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let id = uid as u32;
    set_user_ids(proc, Some(id), Some(id), Some(id))
}

pub fn sys_setgid(gid: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    let id = gid as u32;
    set_group_ids(proc, Some(id), Some(id), Some(id))
}

pub fn sys_setreuid(ruid: usize, euid: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    set_user_ids(proc, id_from_arg(ruid), id_from_arg(euid), None)
}

pub fn sys_setregid(rgid: usize, egid: usize, proc: &Arc<Process>) -> Result<SyscallReturn> {
    set_group_ids(proc, id_from_arg(rgid), id_from_arg(egid), None)
}

pub fn sys_gettimeofday(tv: Vaddr, _tz: Vaddr, proc: &Arc<Process>) -> Result<SyscallReturn> {
    if tv != 0 {
        let duration = Jiffies::elapsed().as_duration();
        let mut data = [0u8; 16];
        data[..8].copy_from_slice(&(duration.as_secs() as i64).to_le_bytes());
        data[8..].copy_from_slice(&(duration.subsec_micros() as i64).to_le_bytes());
        crate::syscall::vfs::copy_to_user(proc, tv, &data)?;
    }
    Ok(SyscallReturn(0))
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

fn get_u32(proc: &Arc<Process>, addr: Vaddr) -> Result<u32> {
    let mut b = [0u8; 4];
    crate::syscall::vfs::copy_from_user(proc, addr, &mut b)?;
    Ok(u32::from_le_bytes(b))
}

fn futex_sleep(proc: &Arc<Process>, addr: Vaddr, val: u32, timeout: Option<core::time::Duration>) -> Result<()> {
    let start = Jiffies::elapsed().as_duration();
    loop {
        if get_u32(proc, addr)? != val {
            return Ok(());
        }
        if let Some(limit) = timeout {
            if Jiffies::elapsed().as_duration().saturating_sub(start) >= limit {
                return Err(Error::new(Errno::ETIMEDOUT));
            }
        }
        ostd::task::Task::yield_now();
    }
}

pub fn sys_futex(
    addr: Vaddr,
    op: usize,
    val: u32,
    timeout: Vaddr,
    proc: &Arc<Process>,
) -> Result<SyscallReturn> {
    let cmd = op & 0x7f;
    const FUTEX_WAIT: usize = 0;
    const FUTEX_WAKE: usize = 1;
    const FUTEX_WAIT_BITSET: usize = 9;
    const FUTEX_WAKE_BITSET: usize = 10;
    match cmd {
        FUTEX_WAIT | FUTEX_WAIT_BITSET => {
            if get_u32(proc, addr)? != val {
                return Err(Error::new(Errno::EAGAIN));
            }
            let deadline = if timeout != 0 {
                let mut data = [0u8; 16];
                crate::syscall::vfs::copy_from_user(proc, timeout, &mut data)?;
                let sec = i64::from_le_bytes(data[..8].try_into().unwrap());
                let nsec = i64::from_le_bytes(data[8..].try_into().unwrap());
                if sec < 0 || nsec < 0 || nsec >= 1_000_000_000 {
                    return Err(Error::new(Errno::EINVAL));
                }
                Some(core::time::Duration::new(sec as u64, nsec as u32))
            } else {
                None
            };
            futex_sleep(proc, addr, val, deadline)?;
            Ok(SyscallReturn(0))
        }
        FUTEX_WAKE | FUTEX_WAKE_BITSET => Ok(SyscallReturn(1)),
        _ => Err(Error::new(Errno::ENOSYS)),
    }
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

fn sleep_duration(proc: &Arc<Process>, req: Vaddr) -> Result<core::time::Duration> {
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
        // TIMER_ABSTIME: req is an absolute monotonic time.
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

pub fn sys_noop() -> Result<SyscallReturn> {
    Ok(SyscallReturn(0))
}

pub fn sys_enosys() -> Result<SyscallReturn> {
    Err(Error::new(Errno::ENOSYS))
}

pub fn sys_set_tid_address() -> Result<SyscallReturn> {
    Ok(SyscallReturn(crate::process::current_process().pid() as isize))
}

pub fn sys_credentials_copy() -> Credentials {
    crate::process::current_process().credentials()
}
