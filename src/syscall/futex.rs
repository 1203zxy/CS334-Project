//! Process-local futexes, including the non-private wait libc uses for join.
use super::SyscallReturn;
use crate::{
    error::{Errno, Error, Result},
    process::Process,
};
use alloc::{collections::VecDeque, sync::Arc};
use core::{
    sync::atomic::{AtomicU8, Ordering},
    time::Duration,
};
use ostd::{
    sync::{SpinLock, Waiter, Waker},
    timer::Jiffies,
};

const WAIT: usize = 0;
const WAKE: usize = 1;
const WAIT_BITSET: usize = 9;
const WAKE_BITSET: usize = 10;
const REALTIME: usize = 256;
const WOKEN: u8 = 1;
const EXPIRED: u8 = 2;
const CANCELLED: u8 = 3;

struct Entry {
    pid: usize,
    addr: usize,
    mask: u32,
    deadline: Option<Duration>,
    waker: Arc<Waker>,
    outcome: Arc<AtomicU8>,
}

// The same IRQ-safe lock serializes compare-and-enqueue, timeout and wake.
// Remove the winner before unblocking it. A wake before park is remembered
// by OSTD's Waiter, even when the user word itself does not change.
static QUEUE: SpinLock<VecDeque<Entry>> = SpinLock::new(VecDeque::new());

fn complete(limit: usize, outcome: u8, matches: impl Fn(&Entry) -> bool) -> usize {
    let mut count = 0;
    let mut queue = QUEUE.disable_irq().lock();
    queue.retain(|e| {
        if count == limit || !matches(e) {
            return true;
        }
        e.outcome.store(outcome, Ordering::Release);
        e.waker.wake_up();
        count += 1;
        false
    });
    count
}

pub(crate) fn tick() {
    let now = Jiffies::elapsed().as_duration();
    complete(usize::MAX, EXPIRED, |e| {
        e.deadline.is_some_and(|d| d <= now)
    });
}

pub(crate) fn cancel(pid: usize) {
    complete(usize::MAX, CANCELLED, |e| e.pid == pid);
}

pub(crate) fn wake(pid: usize, addr: usize, count: usize, mask: u32) -> usize {
    complete(count, WOKEN, |e| {
        e.pid == pid && e.addr == addr && e.mask & mask != 0
    })
}

pub(super) fn dispatch(args: [usize; 6], proc: &Arc<Process>) -> Result<SyscallReturn> {
    let [addr, op, value, timeout, _, bits] = args;
    let cmd = op & 127;
    if addr % 4 != 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    if op & !511 != 0 || (op & REALTIME != 0 && cmd != WAIT_BITSET) {
        return Err(Error::new(Errno::ENOSYS));
    }
    let mask = if matches!(cmd, WAIT_BITSET | WAKE_BITSET) {
        bits as u32
    } else {
        u32::MAX
    };
    if mask == 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    match cmd {
        WAKE | WAKE_BITSET => {
            return Ok(SyscallReturn(
                wake(proc.pid(), addr, value as u32 as usize, mask) as isize,
            ));
        }
        WAIT | WAIT_BITSET => (),
        _ => return Err(Error::new(Errno::ENOSYS)),
    }
    let deadline = if timeout == 0 {
        None
    } else {
        let t = super::misc::sleep_duration(proc, timeout)?;
        let now = Jiffies::elapsed().as_duration();
        Some(if cmd == WAIT {
            now.saturating_add(t)
        } else if op & REALTIME != 0 {
            now.saturating_add(t.saturating_sub(crate::drivers::rtc::realtime()?))
        } else {
            t
        })
    };
    let space = proc.memory_space();
    let reader = space
        .vm_space()
        .reader(addr, 4)
        .map_err(|_| Error::new(Errno::EFAULT))?;
    let (waiter, waker) = Waiter::new_pair();
    let outcome = Arc::new(AtomicU8::new(0));
    {
        let mut queue = QUEUE.disable_irq().lock();
        if proc.exiting() {
            return Err(Error::new(Errno::EINTR));
        }
        if reader
            .atomic_load::<u32>()
            .map_err(|_| Error::new(Errno::EFAULT))?
            != value as u32
        {
            return Err(Error::new(Errno::EAGAIN));
        }
        if deadline.is_some_and(|d| d <= Jiffies::elapsed().as_duration()) {
            return Err(Error::new(Errno::ETIMEDOUT));
        }
        queue.push_back(Entry {
            pid: proc.pid(),
            addr,
            mask,
            deadline,
            waker,
            outcome: outcome.clone(),
        });
    }
    waiter.wait();
    space.vm_space().activate();
    match outcome.load(Ordering::Acquire) {
        WOKEN => Ok(SyscallReturn(0)),
        EXPIRED => Err(Error::new(Errno::ETIMEDOUT)),
        _ => Err(Error::new(Errno::EINTR)),
    }
}
