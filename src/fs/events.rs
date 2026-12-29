//! Common notification path for poll, select, epoll and blocking eventfd I/O.
use crate::{
    error::{Errno, Error, Result},
    process::Process,
};
use alloc::sync::Arc;
use core::time::Duration;
use ostd::{sync::WaitQueue, timer::Jiffies};

static CHANGED: WaitQueue = WaitQueue::new();

pub fn notify() {
    CHANGED.wake_all();
}

/// A timer tick also rechecks deadlines and devices without a readiness IRQ.
pub fn wait<T>(
    proc: &Arc<Process>,
    timeout: Option<Duration>,
    mut check: impl FnMut() -> Result<Option<T>>,
) -> Result<Option<T>> {
    let space = proc.memory_space();
    let deadline = timeout.map(|d| Jiffies::elapsed().as_duration().saturating_add(d));
    CHANGED.wait_until(|| {
        // Another address space may have run on this CPU while we slept.
        space.vm_space().activate();
        if proc.exiting() || proc.service.interrupt() {
            return Some(Err(Error::new(Errno::EINTR)));
        }
        match check() {
            Ok(None) if deadline.is_none_or(|end| Jiffies::elapsed().as_duration() < end) => None,
            result => Some(result),
        }
    })
}
