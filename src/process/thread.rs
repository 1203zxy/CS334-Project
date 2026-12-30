use super::*;
use ostd::cpu::{CpuId, num_cpus};

const RUNNING: usize = usize::MAX;

/// Task-local state. All threads of a group refer to the same Process.
pub(crate) struct Thread {
    process: Weak<Process>,
    pub tid: Pid,
    pub cpu: CpuId,
    pub(super) term_handler: AtomicUsize,
    pub clear_tid: AtomicUsize,
    pub status: AtomicUsize,
    pub fpu: Mutex<FpuContext>,
}

pub fn current_thread() -> Arc<Thread> {
    Task::current()
        .unwrap()
        .data()
        .downcast_ref::<Arc<Thread>>()
        .unwrap()
        .clone()
}

impl Thread {
    // A blocked syscall may resume after another process ran on this CPU.
    // Restore its user mappings before any pending VmReader/VmWriter is used.
    pub(crate) fn restore_vm(&self) {
        if let Some(process) = self.process.upgrade() {
            process.memory_space().vm_space().activate();
        }
    }

    pub(super) fn leader(process: &Arc<Process>, fpu: FpuContext) -> Arc<Self> {
        Arc::new(Self {
            process: Arc::downgrade(process),
            tid: process.pid,
            cpu: CpuId::bsp(),
            term_handler: AtomicUsize::new(0),
            clear_tid: AtomicUsize::new(0),
            status: AtomicUsize::new(RUNNING),
            fpu: Mutex::new(fpu),
        })
    }

    pub(super) fn running(&self) -> bool {
        self.status.load(Ordering::Acquire) == RUNNING
    }

    pub(super) fn process(&self) -> Arc<Process> {
        self.process.upgrade().unwrap()
    }
}

pub(super) struct Group {
    live: Mutex<usize>,
    exit: AtomicUsize,
    spawned: AtomicUsize,
    steps: [AtomicUsize; 2],
    secondary: Mutex<Vec<Pid>>,
}

impl Group {
    pub(super) fn new() -> Self {
        Self {
            live: Mutex::new(1),
            exit: AtomicUsize::new(RUNNING),
            spawned: AtomicUsize::new(0),
            steps: [const { AtomicUsize::new(0) }; 2],
            secondary: Mutex::new(Vec::new()),
        }
    }

    pub(super) fn record(&self, tid: Pid) {
        let cpu = u32::from(crate::scheduler::current_cpu()) as usize;
        self.steps[cpu].fetch_add(1, Ordering::Relaxed);
        if cpu == 1 {
            let mut ids = self.secondary.lock();
            if !ids.contains(&tid) && ids.len() < 128 {
                ids.push(tid);
            }
        }
    }

    pub(super) fn single(&self) -> bool {
        *self.live.lock() == 1
    }
}

impl Process {
    pub fn spawn_thread(
        self: &Arc<Self>,
        ctx: UserContext,
        parent_tid: Option<usize>,
        child_tid: Option<usize>,
        clear: usize,
    ) -> Result<Pid> {
        let tid = alloc_pid();
        let index = self.group.spawned.fetch_add(1, Ordering::Relaxed) + 1;
        let thread = Arc::new(Thread {
            process: Arc::downgrade(self),
            tid,
            cpu: CpuId::new((index % num_cpus()) as u32),
            term_handler: AtomicUsize::new(0),
            clear_tid: AtomicUsize::new(clear),
            status: AtomicUsize::new(RUNNING),
            fpu: Mutex::new(current_thread().fpu.lock().clone()),
        });
        let task = create_user_task(thread, Box::new(ctx))?;
        let mut live = self.group.live.lock();
        if self.exiting() {
            return Err(Error::new(Errno::EAGAIN));
        }
        for addr in [parent_tid, child_tid].into_iter().flatten() {
            crate::syscall::vfs::copy_to_user(self, addr, &(tid as u32).to_le_bytes())?;
        }
        *live += 1;
        drop(live);
        task.run();
        Ok(tid)
    }

    pub fn exiting(&self) -> bool {
        self.group.exit.load(Ordering::Acquire) != RUNNING
    }

    pub fn exit_group(&self, status: u32) {
        if self
            .group
            .exit
            .compare_exchange(
                RUNNING,
                status as usize,
                Ordering::AcqRel,
                Ordering::Acquire,
            )
            .is_ok()
        {
            crate::syscall::futex::cancel(self.pid);
            crate::fs::events::notify();
        }
    }

    pub(super) fn finish_thread(self: &Arc<Self>, thread: &Thread) {
        let addr = thread.clear_tid.swap(0, Ordering::AcqRel);
        if addr != 0 && crate::syscall::vfs::copy_to_user(self, addr, &0u32.to_le_bytes()).is_ok() {
            crate::syscall::futex::wake(self.pid, addr, 1, u32::MAX);
        }
        let mut live = self.group.live.lock();
        *live -= 1;
        if *live != 0 {
            return;
        }
        drop(live);
        if self.group.spawned.load(Ordering::Relaxed) > 0 {
            ostd::early_println!(
                "TRIAL users cpu0_steps={} cpu1_steps={} cpu1_tids={:?}",
                self.group.steps[0].load(Ordering::Relaxed),
                self.group.steps[1].load(Ordering::Relaxed),
                *self.group.secondary.lock()
            );
        }
        let code = if self.exiting() {
            self.group.exit.load(Ordering::Acquire)
        } else {
            thread.status.load(Ordering::Acquire)
        };
        self.exit(code as u32);
    }
}
