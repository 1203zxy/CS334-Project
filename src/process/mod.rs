mod elf;
mod heap;
mod status;

use core::sync::atomic::{AtomicUsize, Ordering};

use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use alloc::sync::{Arc, Weak};
use log::{debug, info};
use ostd::arch::cpu::context::UserContext;
use ostd::arch::cpu::context::{CpuException, FpuContext};
use ostd::early_println;
use ostd::sync::{Mutex, MutexGuard, WaitQueue};
use ostd::task::{Task, TaskOptions};
use ostd::user::{ReturnReason, UserMode, UserModeHooks};

use spin::Once;

use crate::error::{Errno, Error, Result};
use crate::fs::file_table::FileTable;
use crate::mm::MemorySpace;
use crate::process::heap::UserHeap;
use crate::process::status::ProcessStatus;
pub const USER_STACK_SIZE: usize = 8192 * 1024; // 8MB

static PROCESS_TABLE: Mutex<BTreeMap<Pid, Arc<Process>>> = Mutex::new(BTreeMap::new());

#[inline]
pub fn current_process() -> Arc<Process> {
    let current = Task::current().unwrap();
    current
        .data()
        .downcast_ref::<Weak<Process>>()
        .unwrap()
        .upgrade()
        .unwrap()
        .clone()
}

pub struct Process {
    // ======================== Basic info of process ===========================
    /// The id of this process.
    pid: Pid,
    pub fs: crate::fs::access::FsContext,
    /// Process state
    status: ProcessStatus,
    /// The thread of this process
    task: Once<Arc<Task>>,
    fpu: Mutex<FpuContext>,
    /// File table
    file_table: Mutex<FileTable>,

    // ======================== Memory management ===============================
    memory_space: Mutex<Arc<MemorySpace>>,
    // Heap
    heap: UserHeap,

    // ======================== Process-tree fields =================================
    /// Parent process.
    parent_process: Mutex<Weak<Process>>,
    /// Children process.
    children: Mutex<BTreeMap<Pid, Arc<Process>>>,
    /// The WaitQueue for a child process to become a zombie.
    wait_children_queue: WaitQueue,
    exited: WaitQueue,
}

impl Process {
    pub fn new(user_prog_bin: &[u8]) -> Arc<Self> {
        let root = crate::fs::ROOT.get().unwrap().root_inode();
        let fs = crate::fs::access::FsContext::new(Default::default(), root);
        Self::spawn(user_prog_bin, b"init_proc", &[b"init_proc".to_vec()], &[], fs)
            .expect("init ELF")
    }

    pub fn spawn(
        binary: &[u8], path: &[u8], args: &[alloc::vec::Vec<u8>],
        env: &[alloc::vec::Vec<u8>], fs: crate::fs::access::FsContext,
    ) -> Result<Arc<Self>> {
        let (memory_space, user_context) = elf::create_user_space(binary, path, args, env, fs.cred)?;

        let process = Arc::new(Process {
            fs,
            pid: alloc_pid(),
            status: ProcessStatus::new(),
            task: Once::new(),
            fpu: Mutex::new(FpuContext::new()),
            memory_space: Mutex::new(Arc::new(memory_space)),
            heap: UserHeap::new(),
            parent_process: Mutex::new(Weak::new()),
            children: Mutex::new(BTreeMap::new()),
            wait_children_queue: WaitQueue::new(),
            exited: WaitQueue::new(),
            file_table: Mutex::new(FileTable::new_with_standard_io()),
        });

        let task = create_user_task(&process, Box::new(user_context));
        process.task.call_once(|| task);
        process.status.set_runnable();
        PROCESS_TABLE.lock().insert(process.pid(), process.clone());

        Ok(process)
    }

    pub fn fork(self: &Arc<Self>, user_context: &UserContext) -> Arc<Process> {
        let memory_space = self.memory_space().duplicate();

        let user_context = {
            let mut ctx = user_context.clone();
            ctx.set_a0(0);
            ctx
        };

        let child_process = Arc::new(Process {
            pid: alloc_pid(),
            status: ProcessStatus::new(),
            task: Once::new(),
            fpu: Mutex::new(self.fpu.lock().clone()),
            memory_space: Mutex::new(Arc::new(memory_space)),
            heap: self.heap.clone(),
            parent_process: Mutex::new(Arc::downgrade(self)),
            children: Mutex::new(BTreeMap::new()),
            wait_children_queue: WaitQueue::new(),
            exited: WaitQueue::new(),
            file_table: Mutex::new(self.file_table().duplicate()),
            fs: self.fs.fork(),
        });

        let task = create_user_task(&child_process, Box::new(user_context));
        child_process.task.call_once(|| task);
        child_process.status.set_runnable();

        self.children
            .lock()
            .insert(child_process.pid(), child_process.clone());
        PROCESS_TABLE
            .lock()
            .insert(child_process.pid(), child_process.clone());

        child_process
    }

    pub fn exec(&self, binary: &[u8], path: &[u8], args: &[alloc::vec::Vec<u8>],
                env: &[alloc::vec::Vec<u8>]) -> Result<UserContext> {
        let (mut_space, context) = elf::create_user_space(binary, path, args, env, self.fs.cred)?;
        let space = Arc::new(mut_space);
        space.vm_space().activate();
        *self.memory_space.lock() = space;
        self.heap.reset();
        *self.fpu.lock() = FpuContext::new();
        Ok(context)
    }

    pub fn wait(&self, wait_pid: i32) -> Result<(Pid, u32)> {
        let wait_pid = if wait_pid == -1 {
            None
        } else {
            Some(wait_pid.abs() as Pid)
        };

        let res = self.try_wait(wait_pid);

        match res {
            Ok((pid, exit_code)) => return Ok((pid as Pid, exit_code)),
            Err(err) if err.code == Errno::EAGAIN => {}
            Err(err) => return Err(err),
        }

        // No child exit, waiting...
        let wait_queue = &self.wait_children_queue;
        Ok(wait_queue.wait_until(|| self.try_wait(wait_pid).ok()))
    }

    pub fn reparent_children_to_init(&self) {
        const INIT_PROCESS_ID: Pid = 1;
        if self.pid == INIT_PROCESS_ID || self.children.lock().is_empty() {
            return;
        }

        // Do re-parenting
        let init_process = {
            let process_table = PROCESS_TABLE.lock();
            process_table.get(&INIT_PROCESS_ID).unwrap().clone()
        };

        let mut init_children = init_process.children.lock();
        let mut self_children = self.children.lock();
        while let Some((pid, child)) = self_children.pop_first() {
            *child.parent_process.lock() = Arc::downgrade(&init_process);
            init_children.insert(pid, child);
        }
    }

    pub fn parent_process(&self) -> Option<Arc<Process>> {
        self.parent_process.lock().upgrade()
    }

    pub fn exit(&self, exit_code: u32) {
        {
            let mut table = self.file_table.lock();
            table.release_locks(self.pid(), false);
            table.clear();
        }
        self.status.exit(exit_code);
        self.exited.wake_all();
        self.reparent_children_to_init();
        // Wakeup the parent process if it is waiting.
        if let Some(parent) = self.parent_process() {
            parent.wait_children_queue.wake_all();
        }
    }

    pub fn file_table(&self) -> MutexGuard<FileTable> {
        self.file_table.lock()
    }

    pub fn is_zombie(&self) -> bool {
        self.status.is_zombie()
    }

    pub fn exit_code(&self) -> Option<u32> {
        self.status.exit_code()
    }

    pub fn pid(&self) -> Pid {
        self.pid
    }

    pub fn join(&self) -> u32 {
        self.exited.wait_until(|| self.exit_code())
    }

    pub fn run(&self) {
        self.task.get().unwrap().run();
    }

    pub fn memory_space(&self) -> Arc<MemorySpace> {
        self.memory_space.lock().clone()
    }

    pub fn heap(&self) -> &UserHeap {
        &self.heap
    }

    fn try_wait(&self, pid: Option<Pid>) -> Result<(Pid, u32)> {
        let mut children = self.children.lock();
        if children.is_empty() {
            return Err(Error::new(Errno::ECHILD));
        }

        let mut wait_pid = None;
        if let Some(pid) = pid {
            if let Some(child) = children.get(&pid) {
                if child.status.is_zombie() {
                    wait_pid = Some(pid);
                }
            } else {
                return Err(Error::new(Errno::ECHILD));
            }
        } else {
            for (child_pid, child) in children.iter() {
                debug!(
                    "try_wait: check child pid = {}, is zombie = {:?}",
                    child_pid,
                    child.status.is_zombie()
                );
                if child.status.is_zombie() {
                    wait_pid = Some(*child_pid);
                    break;
                }
            }
        }

        debug!("try_wait: wait_pid = {:?}", wait_pid);

        if let Some(pid) = wait_pid {
            let child = children.remove(&pid).unwrap();
            PROCESS_TABLE.lock().remove(&pid);
            return Ok((pid, child.status.exit_code().unwrap()));
        }

        Err(Error::new(crate::error::Errno::EAGAIN))
    }
}

fn create_user_task(process: &Arc<Process>, user_context: Box<UserContext>) -> Arc<Task> {
    struct YieldOnInterrupt<'a>(&'a Arc<ostd::mm::VmSpace>);
    impl UserModeHooks for YieldOnInterrupt<'_> {
        fn pre_user_run(&self, _guard: &ostd::irq::DisabledLocalIrqGuard) {
            self.0.activate();
        }
        fn has_kernel_event(&self) -> bool {
            true
        }
    }

    TaskOptions::new(move || {
        let process = current_process();
        let mut user_mode = UserMode::new(*user_context);
        while !process.is_zombie() {
            let memory = process.memory_space();
            process.fpu.lock().load();
            let why = user_mode.execute(&YieldOnInterrupt(memory.vm_space()));
            process.fpu.lock().save();
            match why {
                ReturnReason::UserException => {
                    let exception = user_mode.context_mut().take_exception().unwrap();
                    let handled = match exception {
                        CpuException::LoadPageFault(address) =>
                            crate::mm::page_fault_handler(&process, address, riscv::register::scause::Exception::LoadPageFault).is_ok(),
                        CpuException::StorePageFault(address) =>
                            crate::mm::page_fault_handler(&process, address, riscv::register::scause::Exception::StorePageFault).is_ok(),
                        _ => false,
                    };
                    if !handled {
                        let signal = if matches!(exception, CpuException::IllegalInstruction(_)) { 4 } else { 11 };
                        early_println!("LAB14 task {} fault {:?}", process.pid(), exception);
                        process.exit(signal);
                    }
                }
                ReturnReason::UserSyscall => {
                    crate::syscall::handle_syscall(user_mode.context_mut(), &process);
                }
                ReturnReason::KernelEvent => Task::yield_now(),
            }
        }
    })
    .data(Arc::downgrade(process))
    .build()
    .expect("user task").into()
}

type Pid = usize;

fn alloc_pid() -> Pid {
    static NEXT_PID: AtomicUsize = AtomicUsize::new(1);
    NEXT_PID.fetch_add(1, Ordering::Relaxed)
}
