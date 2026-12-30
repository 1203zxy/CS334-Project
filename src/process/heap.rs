use core::sync::atomic::{AtomicUsize, Ordering};

use align_ext::AlignExt;
use ostd::mm::{PAGE_SIZE, PageFlags, Vaddr};

use crate::mm::area::VmArea;

use super::current_process;

#[derive(Debug)]
pub struct UserHeap {
    base: AtomicUsize,
    limit: AtomicUsize,
    current_end: AtomicUsize,
    mapped_end: AtomicUsize,
}

impl UserHeap {
    pub fn new() -> Self {
        Self::new_with_base(0x1000_0000, 64 * 1024 * 1024)
    }

    pub fn new_with_base(base: Vaddr, limit: usize) -> Self {
        Self {
            base: AtomicUsize::new(base),
            limit: AtomicUsize::new(limit),
            current_end: AtomicUsize::new(base),
            mapped_end: AtomicUsize::new(base),
        }
    }

    pub fn current_end(&self) -> usize {
        self.current_end.load(Ordering::Relaxed)
    }

    pub fn reset(&self) {
        let base = self.base.load(Ordering::Acquire);
        self.current_end.store(base, Ordering::Release);
        self.mapped_end.store(base, Ordering::Release);
    }

    pub fn reset_to(&self, base: Vaddr, limit: usize) {
        self.base.store(base, Ordering::Release);
        self.limit.store(limit, Ordering::Release);
        self.current_end.store(base, Ordering::Release);
        self.mapped_end.store(base, Ordering::Release);
    }

    pub fn base(&self) -> Vaddr {
        self.base.load(Ordering::Acquire)
    }

    pub fn limit(&self) -> usize {
        self.limit.load(Ordering::Acquire)
    }

    pub fn brk(&self, new_end: Option<Vaddr>) -> Option<Vaddr> {
        match new_end {
            Some(new_end) => {
                let process = current_process();
                let base = self.base.load(Ordering::Acquire);
                let current_end = self.current_end.load(Ordering::Acquire);
                let limit_end = base.checked_add(self.limit.load(Ordering::Acquire))?;
                if new_end > limit_end || new_end < base {
                    return None;
                }
                if new_end <= current_end {
                    self.current_end.store(new_end, Ordering::Release);
                    return Some(new_end);
                }
                // Pages below the high-water mark stay mapped when brk shrinks;
                // only newly reached pages are mapped on a later grow.
                let mapped_end = self.mapped_end.load(Ordering::Acquire);
                let old_vaddr = mapped_end.align_up(PAGE_SIZE);
                let new_vaddr = new_end.align_up(PAGE_SIZE);

                if new_vaddr > old_vaddr {
                    let pages = (new_vaddr - old_vaddr) / PAGE_SIZE;
                    if process
                        .memory_space()
                        .map(VmArea::new(old_vaddr, pages, PageFlags::RW))
                        .is_err()
                    {
                        return None;
                    }
                    self.mapped_end.store(new_vaddr, Ordering::Release);
                }
                self.current_end.store(new_end, Ordering::Release);
                Some(new_end)
            }
            None => Some(self.current_end.load(Ordering::Relaxed)),
        }
    }
}

impl Default for UserHeap {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for UserHeap {
    fn clone(&self) -> Self {
        Self {
            base: AtomicUsize::new(self.base.load(Ordering::Acquire)),
            limit: AtomicUsize::new(self.limit.load(Ordering::Acquire)),
            current_end: AtomicUsize::new(self.current_end.load(Ordering::Relaxed)),
            mapped_end: AtomicUsize::new(self.mapped_end.load(Ordering::Relaxed)),
        }
    }
}
