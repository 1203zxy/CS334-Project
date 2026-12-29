// SPDX-License-Identifier: MPL-2.0
// Diagnostic pinning using the public OSTD FIFO scheduler interfaces.
// Based on ostd/src/task/scheduler/fifo_scheduler.rs (Asterinas v0.18.0).

use alloc::{boxed::Box, collections::VecDeque, sync::Arc, vec::Vec};
use ostd::{
    cpu::{CpuId, PinCurrentCpu, num_cpus},
    sync::SpinLock,
    task::{
        Task, disable_preempt,
        scheduler::{EnqueueFlags, LocalRunQueue, Scheduler, UpdateFlags, inject_scheduler},
    },
};

pub(crate) fn current_cpu() -> CpuId {
    disable_preempt().current_cpu()
}

pub(crate) fn init() {
    ostd::task::inject_post_schedule_handler(|| {
        if let Some(task) = Task::current() {
            if let Some(thread) = task.data().downcast_ref::<Arc<crate::process::Thread>>() {
                thread.restore_vm();
            }
        }
    });
    let queues = (0..num_cpus()).map(|_| SpinLock::new(Queue::default())).collect();
    inject_scheduler(Box::leak(Box::new(PinnedFifo { queues })));
}

struct PinnedFifo {
    queues: Vec<SpinLock<Queue>>,
}

type TaskRef = Arc<Task>;

#[derive(Default)]
struct Queue {
    current: Option<TaskRef>,
    pending: VecDeque<TaskRef>,
}

fn index(cpu: CpuId) -> usize {
    u32::from(cpu) as usize
}

impl Scheduler<Task> for PinnedFifo {
    fn enqueue(&self, task: TaskRef, _: EnqueueFlags) -> Option<CpuId> {
        let requested = task.data().downcast_ref::<CpuId>().copied()
            .or_else(|| task.data().downcast_ref::<Arc<crate::process::Thread>>().map(|t| t.cpu))
            .unwrap_or_else(CpuId::bsp);
        // Recheck queued state while holding the target queue lock, as a
        // running task may be transitioning to sleep when another CPU wakes it.
        let target = task.schedule_info().cpu.set_if_is_none(requested)
            .err().unwrap_or(requested);
        let mut queue = self.queues[index(target)].disable_irq().lock();
        if queue.current.as_ref().is_some_and(|running| Arc::ptr_eq(running, &task))
            || queue.pending.iter().any(|queued| Arc::ptr_eq(queued, &task))
        {
            return None;
        }
        let _ = task.schedule_info().cpu.set_if_is_none(target);
        queue.pending.push_back(task);
        (target != current_cpu()).then_some(target)
    }

    fn local_rq_with(&self, f: &mut dyn FnMut(&dyn LocalRunQueue<Task>)) {
        let guard = disable_preempt();
        f(&*self.queues[index(guard.current_cpu())].disable_irq().lock());
    }

    fn mut_local_rq_with(&self, f: &mut dyn FnMut(&mut dyn LocalRunQueue<Task>)) {
        let guard = disable_preempt();
        f(&mut *self.queues[index(guard.current_cpu())].disable_irq().lock());
    }
}

impl LocalRunQueue<Task> for Queue {
    fn current(&self) -> Option<&TaskRef> {
        self.current.as_ref()
    }

    fn update_current(&mut self, flags: UpdateFlags) -> bool {
        flags != UpdateFlags::Tick && !self.pending.is_empty()
    }

    fn try_pick_next(&mut self) -> Option<&TaskRef> {
        let next = self.pending.pop_front()?;
        if let Some(current) = self.current.replace(next) {
            self.pending.push_back(current);
        }
        self.current.as_ref()
    }

    fn dequeue_current(&mut self) -> Option<TaskRef> {
        self.current.take().inspect(|task| task.schedule_info().cpu.set_to_none())
    }
}
