use super::{FileLike, POLLIN, POLLOUT, events};
use crate::{
    error::{Errno, Error, Result},
    process::current_process,
};
use core::time::Duration;
use ostd::{
    mm::{VmReader, VmWriter},
    sync::Mutex,
};

const NONBLOCK: u32 = 0x800;
const SEMAPHORE: u32 = 1;
const MAX: u64 = u64::MAX - 1;

pub struct EventFd {
    state: Mutex<Counter>,
}
struct Counter {
    value: u64,
    flags: u32,
    edges: [u64; 2],
}
impl Counter {
    fn ready(&self) -> i16 {
        (if self.value != 0 { POLLIN } else { 0 }) | (if self.value < MAX { POLLOUT } else { 0 })
    }

    fn set(&mut self, value: u64) {
        let before = self.ready();
        self.value = value;
        let rising = self.ready() & !before;
        for (i, bit) in [POLLIN, POLLOUT].into_iter().enumerate() {
            if rising & bit != 0 {
                self.edges[i] = self.edges[i].wrapping_add(1);
            }
        }
    }
}

impl EventFd {
    pub fn new(value: u32, flags: u32) -> Result<Self> {
        if flags & !(NONBLOCK | SEMAPHORE) != 0 {
            return Err(Error::new(Errno::EINVAL));
        }
        Ok(Self {
            state: Mutex::new(Counter {
                value: value.into(),
                flags,
                edges: [0; 2],
            }),
        })
    }
    fn update(&self, mut operation: impl FnMut(&mut Counter) -> Result<bool>) -> Result<usize> {
        let timeout = (self.state.lock().flags & NONBLOCK != 0).then_some(Duration::ZERO);
        events::wait(&current_process(), timeout, || {
            Ok(operation(&mut self.state.lock())?.then_some(()))
        })?
        .ok_or(Error::new(Errno::EAGAIN))?;
        events::notify();
        Ok(8)
    }
}
impl FileLike for EventFd {
    fn special(&self) -> Option<super::Special> {
        Some(super::Special::Anonymous)
    }
    fn access_flags(&self) -> u32 {
        2 | (self.state.lock().flags & NONBLOCK)
    }
    fn set_status_flags(&self, flags: u32) -> Result<()> {
        let mut state = self.state.lock();
        state.flags = (state.flags & SEMAPHORE) | (flags & NONBLOCK);
        Ok(())
    }
    fn poll_ready(&self, mask: i16) -> i16 {
        self.state.lock().ready() & mask
    }
    fn poll_snapshot(&self, mask: i16) -> (i16, [u64; 2]) {
        let state = self.state.lock();
        (state.ready() & mask, state.edges)
    }
    fn read(&self, mut dst: VmWriter) -> Result<usize> {
        if dst.avail() < 8 {
            return Err(Error::new(Errno::EINVAL));
        }
        self.update(|s| {
            if s.value == 0 {
                return Ok(false);
            }
            let value = if s.flags & SEMAPHORE != 0 { 1 } else { s.value };
            dst.write_val(&value)
                .map_err(|_| Error::new(Errno::EFAULT))?;
            s.set(s.value - value);
            Ok(true)
        })
    }
    fn write(&self, mut src: VmReader) -> Result<usize> {
        if src.remain() < 8 {
            return Err(Error::new(Errno::EINVAL));
        }
        let value = src
            .read_val::<u64>()
            .map_err(|_| Error::new(Errno::EFAULT))?;
        if value == u64::MAX {
            return Err(Error::new(Errno::EINVAL));
        }
        self.update(|s| {
            if value > MAX - s.value {
                return Ok(false);
            }
            s.set(s.value + value);
            Ok(true)
        })
    }
}
