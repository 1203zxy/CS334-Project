//! POSIX process-owned byte range locks. Ranges are half-open.
use crate::error::{Errno, Error, Result};
use alloc::vec::Vec;
use ostd::sync::{Mutex, WaitQueue};

#[derive(Clone, Copy)]
pub struct RangeLock {
    pub pid: usize,
    pub start: u64,
    pub end: u64,
    pub exclusive: bool,
}
impl RangeLock {
    fn overlaps(self, other: Self) -> bool {
        self.start < other.end && other.start < self.end
    }
}

pub struct Locks {
    held: Mutex<Vec<RangeLock>>,
    changed: WaitQueue,
}
impl Locks {
    pub fn new() -> Self {
        Self {
            held: Mutex::new(Vec::new()),
            changed: WaitQueue::new(),
        }
    }
    pub fn release(&self, pid: usize) {
        let mut held = self.held.lock();
        let before = held.len();
        held.retain(|l| l.pid != pid);
        if held.len() != before {
            drop(held);
            self.changed.wake_all();
        }
    }
    pub fn apply(
        &self,
        request: RangeLock,
        query: bool,
        unlock: bool,
        blocking: bool,
    ) -> Result<Option<RangeLock>> {
        let try_lock = || {
            let mut held = self.held.lock();
            let conflict = held.iter().copied().find(|l| {
                l.pid != request.pid && l.overlaps(request) && (l.exclusive || request.exclusive)
            });
            if query {
                return Some(Ok(conflict));
            }
            if !unlock && conflict.is_some() {
                return if blocking {
                    None
                } else {
                    Some(Err(Error::new(Errno::EAGAIN)))
                };
            }
            // Replace only the caller's overlapping intervals, preserving both tails.
            let mut tails = Vec::new();
            held.retain(|&l| {
                if l.pid != request.pid || !l.overlaps(request) {
                    return true;
                }
                if l.start < request.start {
                    tails.push(RangeLock {
                        end: request.start,
                        ..l
                    })
                }
                if l.end > request.end {
                    tails.push(RangeLock {
                        start: request.end,
                        ..l
                    })
                }
                false
            });
            held.extend(tails);
            if !unlock {
                held.push(request)
            }
            drop(held);
            self.changed.wake_all();
            Some(Ok(None))
        };
        self.changed.wait_until(try_lock)
    }
}
