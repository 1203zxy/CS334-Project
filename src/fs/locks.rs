//! POSIX process-owned byte range locks. Ranges are half-open.
use crate::error::{Errno, Error, Result};
use alloc::vec::Vec;
use ostd::sync::Mutex;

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
}
impl Locks {
    pub fn new() -> Self {
        Self {
            held: Mutex::new(Vec::new()),
        }
    }
    pub fn release(&self, pid: usize) {
        let mut held = self.held.lock();
        let before = held.len();
        held.retain(|l| l.pid != pid);
        if held.len() != before {
            drop(held);
            super::events::notify();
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
            // Each owner has disjoint ranges, so at most two tails survive.
            // Merge adjacent locks too: F_GETLK reports the whole blocking range.
            let mut merged = request;
            let (mut left, mut right) = (None, None);
            let mut relaxed = false;
            held.retain(|&l| {
                if l.pid != request.pid {
                    return true;
                }
                if !unlock
                    && l.exclusive == request.exclusive
                    && l.start <= request.end
                    && request.start <= l.end
                {
                    merged.start = merged.start.min(l.start);
                    merged.end = merged.end.max(l.end);
                    return false;
                }
                if !l.overlaps(request) {
                    return true;
                }
                relaxed |= unlock || l.exclusive;
                if l.start < request.start {
                    left = Some(RangeLock {
                        end: request.start,
                        ..l
                    });
                }
                if l.end > request.end {
                    right = Some(RangeLock {
                        start: request.end,
                        ..l
                    });
                }
                false
            });
            held.extend(left);
            held.extend(right);
            if !unlock {
                held.push(merged);
            }
            drop(held);
            if relaxed {
                super::events::notify();
            }
            Some(Ok(None))
        };
        if blocking {
            super::events::wait_io(try_lock)
        } else {
            try_lock().unwrap_or_else(|| Err(Error::new(Errno::EAGAIN)))
        }
    }
}
