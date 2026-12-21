//! QEMU virt Goldfish RTC, shared by filesystem and userspace clocks.
use crate::error::{Errno, Error, Result};
use core::time::Duration;
use ostd::{io::IoMem, mm::VmIoOnce, sync::Mutex};

static RTC: Mutex<Option<IoMem>> = Mutex::new(None);

pub fn init() -> Result<()> {
    let mut guard = RTC.lock();
    if guard.is_none() {
        *guard = Some(IoMem::acquire(0x101000..0x102000).map_err(|_| Error::new(Errno::EIO))?);
    }
    Ok(())
}

pub fn realtime() -> Result<Duration> {
    let guard = RTC.lock();
    let rtc = guard.as_ref().ok_or(Error::new(Errno::ENOSYS))?;
    // Reading the low word latches the high word. Keep the pair serialized.
    let low = rtc
        .read_once::<u32>(0)
        .map_err(|_| Error::new(Errno::EIO))?;
    let high = rtc
        .read_once::<u32>(4)
        .map_err(|_| Error::new(Errno::EIO))?;
    Ok(Duration::from_nanos(
        (u64::from(high) << 32) | u64::from(low),
    ))
}
