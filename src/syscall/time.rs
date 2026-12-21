use core::time::Duration;

use alloc::sync::Arc;
use int_to_c_enum::TryFromInt;
use log::debug;
use ostd::{mm::Vaddr, timer::Jiffies};

use super::SyscallReturn;

use crate::{
    error::{Errno, Error, Result},
    process::Process,
};

pub fn sys_clock_gettime(
    clockid: i32,
    timespec_addr: Vaddr,
    current_process: &Arc<Process>,
) -> Result<SyscallReturn> {
    debug!("Gettime, clockid: {}", clockid);

    let clock = ClockId::try_from(clockid).map_err(|_| Error::new(Errno::EINVAL))?;
    let duration = match clock {
        ClockId::CLOCK_REALTIME | ClockId::CLOCK_REALTIME_COARSE => {
            crate::drivers::rtc::realtime()?
        }
        ClockId::CLOCK_MONOTONIC | ClockId::CLOCK_MONOTONIC_COARSE => {
            Jiffies::elapsed().as_duration()
        }
        _ => return Err(Error::new(Errno::ENOSYS)),
    };

    let space = current_process.memory_space();
    let vm_space = space.vm_space();

    vm_space
        .writer(timespec_addr, size_of::<timespec_t>())
        .and_then(|mut writer| writer.write_val(&timespec_t::from(duration)))
        .map_err(|_| Error::new(Errno::EFAULT))?;

    Ok(SyscallReturn(0))
}

#[derive(Debug, Copy, Clone, TryFromInt, PartialEq)]
#[repr(i32)]
#[allow(non_camel_case_types)]
pub enum ClockId {
    CLOCK_REALTIME = 0,
    CLOCK_MONOTONIC = 1,
    CLOCK_PROCESS_CPUTIME_ID = 2,
    CLOCK_THREAD_CPUTIME_ID = 3,
    CLOCK_MONOTONIC_RAW = 4,
    CLOCK_REALTIME_COARSE = 5,
    CLOCK_MONOTONIC_COARSE = 6,
    CLOCK_BOOTTIME = 7,
}

#[repr(C)]
#[derive(
    Debug,
    Default,
    Copy,
    Clone,
    zerocopy::FromBytes,
    zerocopy::IntoBytes,
    zerocopy::Immutable,
    zerocopy::KnownLayout,
)]
pub struct timespec_t {
    pub sec: i64,
    pub nsec: i64,
}

impl From<Duration> for timespec_t {
    fn from(duration: Duration) -> timespec_t {
        let sec = duration.as_secs() as i64;
        let nsec = duration.subsec_nanos() as i64;
        timespec_t { sec, nsec }
    }
}

// RV64 timeval has two signed 64-bit fields, timezone has two 32-bit fields.
pub fn sys_gettimeofday(tv: Vaddr, tz: Vaddr, process: &Process) -> Result<SyscallReturn> {
    let space = process.memory_space();
    let vm = space.vm_space();
    if tv != 0 {
        let now = crate::drivers::rtc::realtime()?;
        let pair = [now.as_secs() as i64, now.subsec_micros() as i64];
        vm.writer(tv, core::mem::size_of_val(&pair))
            .and_then(|mut w| w.write_val(&pair))
            .map_err(|_| Error::new(Errno::EFAULT))?;
    }
    if tz != 0 {
        vm.writer(tz, 8)
            .and_then(|mut w| w.write_val(&[0i32; 2]))
            .map_err(|_| Error::new(Errno::EFAULT))?;
    }
    Ok(SyscallReturn(0))
}
