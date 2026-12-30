use super::{FileLike, POLLERR, POLLHUP, POLLIN, POLLOUT, events};
use crate::error::{Errno, Error, Result};
use alloc::{
    sync::{Arc, Weak},
    vec::Vec,
};
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use ostd::{
    mm::{VmReader, VmWriter},
    sync::Mutex,
};

const ADD: usize = 1;
const DEL: usize = 2;
const MOD: usize = 3;
const EDGE: u32 = 1 << 31;
const ONESHOT: u32 = 1 << 30;

/// The registration key is the descriptor number plus its open file description.
/// Weak references let the last close release a pipe endpoint immediately.
struct Watch {
    fd: i32,
    file: Weak<dyn FileLike>,
    interest: u32,
    data: u64,
    last: i16,
    generations: [u64; 2],
    disabled: bool,
}
impl Watch {
    fn sample(&self) -> (i16, [u64; 2]) {
        if self.disabled {
            return (0, [0; 2]);
        }
        let Some(file) = self.file.upgrade() else {
            return (0, [0; 2]);
        };
        file.poll_snapshot(self.interest as i16 | POLLERR | POLLHUP)
    }
    fn pending(&self, ready: i16, generations: [u64; 2]) -> i16 {
        if self.interest & EDGE == 0 {
            return ready;
        }
        // A source may have drained and become ready again between two waits.
        let mut seen = self.last;
        for (i, bit) in [POLLIN, POLLOUT].into_iter().enumerate() {
            if generations[i] != self.generations[i] {
                seen &= !bit;
            }
        }
        ready & !seen
    }
}

pub struct Epoll(Mutex<Vec<Watch>>, AtomicU32);
impl Epoll {
    pub fn new() -> Self {
        Self(Mutex::new(Vec::new()), AtomicU32::new(0))
    }

    pub fn control(
        &self,
        op: usize,
        fd: i32,
        file: &Arc<dyn FileLike>,
        interest: u32,
        data: u64,
    ) -> Result<()> {
        if file.as_epoll().is_some() {
            return Err(Error::new(Errno::EINVAL));
        }
        if file.as_inode().is_some() {
            return Err(Error::new(Errno::EPERM));
        }
        let mut list = self.0.lock();
        list.retain(|w| w.file.strong_count() != 0);
        let file = Arc::downgrade(file);
        let found = list.iter().position(|w| w.fd == fd && w.file.ptr_eq(&file));
        let watch = Watch {
            fd,
            file,
            interest,
            data,
            last: 0,
            generations: [0; 2],
            disabled: false,
        };
        match (op, found) {
            (ADD, None) => {
                list.try_reserve(1).map_err(|_| Error::new(Errno::ENOMEM))?;
                list.push(watch);
            }
            (ADD, Some(_)) => return Err(Error::new(Errno::EEXIST)),
            (DEL, Some(i)) => {
                list.remove(i);
            }
            (MOD, Some(i)) => list[i] = watch,
            (DEL | MOD, None) => return Err(Error::new(Errno::ENOENT)),
            _ => return Err(Error::new(Errno::EINVAL)),
        }
        drop(list);
        events::notify();
        Ok(())
    }

    pub fn collect(
        &self,
        limit: usize,
        mut emit: impl FnMut(usize, u32, u64) -> Result<()>,
    ) -> Result<Option<usize>> {
        let mut list = self.0.lock();
        list.retain(|w| w.file.strong_count() != 0);
        let mut count = 0;
        let mut scanned = 0;
        for watch in list.iter_mut() {
            let (ready, generations) = watch.sample();
            let pending = watch.pending(ready, generations);
            if pending != 0 {
                if let Err(e) = emit(count, pending as u16 as u32, watch.data) {
                    if count == 0 {
                        return Err(e);
                    }
                    break;
                }
                count += 1;
                watch.disabled = watch.interest & ONESHOT != 0;
            }
            watch.last = ready;
            watch.generations = generations;
            scanned += 1;
            if count == limit {
                break;
            }
        }
        // Rotate so that a permanently ready descriptor cannot starve the rest.
        list.rotate_left(scanned);
        Ok((count != 0).then_some(count))
    }
}
impl FileLike for Epoll {
    fn special(&self) -> Option<super::Special> {
        Some(super::Special::Anonymous)
    }
    fn as_epoll(&self) -> Option<&Self> {
        Some(self)
    }
    fn access_flags(&self) -> u32 {
        2 | self.1.load(Relaxed)
    }
    fn set_status_flags(&self, flags: u32) -> Result<()> {
        self.1.store(flags & super::util::O_NONBLOCK, Relaxed);
        Ok(())
    }
    fn read(&self, _: VmWriter) -> Result<usize> {
        Err(Error::new(Errno::EINVAL))
    }
    fn write(&self, _: VmReader) -> Result<usize> {
        Err(Error::new(Errno::EINVAL))
    }
    fn poll_ready(&self, mask: i16) -> i16 {
        if mask & POLLIN != 0
            && self.0.lock().iter().any(|w| {
                let (ready, gens) = w.sample();
                w.pending(ready, gens) != 0
            })
        {
            POLLIN
        } else {
            0
        }
    }
}
