mod elf;
mod heap;
mod status;

use core::sync::atomic::{AtomicUsize, Ordering};

use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use log::debug;
use ostd::arch::cpu::context::UserContext;
use ostd::arch::cpu::context::{CpuException, FpuContext};
use ostd::early_println;
use ostd::sync::{Mutex, MutexGuard, WaitQueue};
use ostd::task::{Task, TaskOptions};
use ostd::user::{ReturnReason, UserContextApi, UserMode, UserModeHooks};

use spin::Once;

use crate::error::{Errno, Error, Result};
use crate::fs::file_table::FileTable;
use crate::mm::MemorySpace;
use crate::process::heap::UserHeap;
use crate::process::status::ProcessStatus;
pub const USER_STACK_SIZE: usize = 8192 * 1024; // 8MB

static PROCESS_TABLE: Mutex<BTreeMap<Pid, Arc<Process>>> = Mutex::new(BTreeMap::new());

pub fn process_count() -> usize {
    PROCESS_TABLE.lock().len()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Credentials {
    pub uid: u32,
    pub euid: u32,
    pub suid: u32,
    pub gid: u32,
    pub egid: u32,
    pub sgid: u32,
}

impl Credentials {
    pub fn root() -> Self {
        Self {
            uid: 0,
            euid: 0,
            suid: 0,
            gid: 0,
            egid: 0,
            sgid: 0,
        }
    }

    pub fn new(uid: u32, gid: u32) -> Self {
        Self {
            uid,
            euid: uid,
            suid: uid,
            gid,
            egid: gid,
            sgid: gid,
        }
    }
}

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
    /// Process state
    status: ProcessStatus,
    /// The thread of this process
    task: Once<Arc<Task>>,
    fpu: Mutex<FpuContext>,
    /// File table
    file_table: Mutex<FileTable>,
    /// Credentials
    creds: Mutex<Credentials>,
    /// Current working directory
    cwd: Mutex<String>,
    /// File creation mask
    umask: AtomicUsize,

    // ======================== Memory management ===============================
    memory_space: Mutex<Arc<MemorySpace>>,
    // Heap
    heap: Mutex<UserHeap>,

    // ======================== Process-tree fields =================================
    /// Parent process.
    parent_process: Mutex<Weak<Process>>,
    /// Children process.
    children: Mutex<BTreeMap<Pid, Arc<Process>>>,
    /// The WaitQueue for a child process to become a zombie.
    wait_children_queue: WaitQueue,
    exited: WaitQueue,
}

fn heap_base_for(program: &[u8]) -> usize {
    if program.len() >= 20
        && u16::from_le_bytes(program[16..18].try_into().unwrap()) == 3
    {
        0x2400_0000
    } else {
        0x1000_0000
    }
}

impl Process {
    pub fn new(user_prog_bin: &[u8]) -> Arc<Self> {
        Self::spawn(
            user_prog_bin,
            None,
            b"init_proc",
            &[b"init_proc".to_vec()],
            &[],
            Credentials::root(),
            "/",
            0o022,
            FileTable::new_with_standard_io(),
        )
        .expect("init ELF")
    }

    pub fn spawn(
        program: &[u8],
        interpreter: Option<&[u8]>,
        path: &[u8],
        args: &[Vec<u8>],
        env: &[Vec<u8>],
        creds: Credentials,
        cwd: &str,
        umask: usize,
        file_table: FileTable,
    ) -> Result<Arc<Self>> {
        let ids = (creds.uid, creds.euid, creds.gid, creds.egid);
        let owned_interpreter = if interpreter.is_none() {
            match elf::interp_path(program)? {
                Some(path_bytes) => {
                    let name = core::str::from_utf8(&path_bytes)
                        .map_err(|_| Error::new(Errno::ENOEXEC))?;
                    Some(crate::fs::read_all_path(name, "/")?)
                }
                None => None,
            }
        } else {
            None
        };
        let interpreter = interpreter.or(owned_interpreter.as_deref());
        let (memory_space, user_context) =
            elf::create_user_space(program, interpreter, path, args, env, ids)?;

        let process = Arc::new(Process {
            pid: alloc_pid(),
            status: ProcessStatus::new(),
            task: Once::new(),
            fpu: Mutex::new(FpuContext::new()),
            memory_space: Mutex::new(Arc::new(memory_space)),
            heap: Mutex::new(UserHeap::new_with_base(
                heap_base_for(program),
                64 * 1024 * 1024,
            )),
            parent_process: Mutex::new(Weak::new()),
            children: Mutex::new(BTreeMap::new()),
            wait_children_queue: WaitQueue::new(),
            exited: WaitQueue::new(),
            file_table: Mutex::new(file_table),
            creds: Mutex::new(creds),
            cwd: Mutex::new(String::from(cwd)),
            umask: AtomicUsize::new(umask),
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
            heap: Mutex::new(self.heap.lock().clone()),
            parent_process: Mutex::new(Arc::downgrade(self)),
            children: Mutex::new(BTreeMap::new()),
            wait_children_queue: WaitQueue::new(),
            exited: WaitQueue::new(),
            file_table: Mutex::new(self.file_table().duplicate()),
            creds: Mutex::new(*self.creds.lock()),
            cwd: Mutex::new(self.cwd.lock().clone()),
            umask: AtomicUsize::new(self.umask.load(Ordering::Relaxed)),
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

    pub fn exec(&self, binary: &[u8], path: &[u8], args: &[Vec<u8>],
                env: &[Vec<u8>]) -> Result<UserContext> {
        let interp_path = elf::interp_path(binary)?;
        let interp = match interp_path {
            Some(path_bytes) => {
                let name = core::str::from_utf8(&path_bytes)
                    .map_err(|_| Error::new(Errno::ENOEXEC))?;
                Some(crate::fs::read_all_path(name, "/")?)
            }
            None => None,
        };
        let creds = *self.creds.lock();
        let ids = (creds.uid, creds.euid, creds.gid, creds.egid);
        let (mut_space, context) =
            elf::create_user_space(binary, interp.as_deref(), path, args, env, ids)?;
        let space = Arc::new(mut_space);
        space.vm_space().activate();
        *self.memory_space.lock() = space;
        *self.heap.lock() = UserHeap::new_with_base(
            heap_base_for(binary),
            64 * 1024 * 1024,
        );
        *self.fpu.lock() = FpuContext::new();
        self.file_table.lock().close_cloexec();
        Ok(context)
    }

    pub fn wait(&self, wait_pid: i32, options: i32) -> Result<Option<(Pid, u32)>> {
        let wait_pid = if wait_pid <= 0 {
            // Process groups are not modeled yet; treat 0 like "any child".
            None
        } else {
            Some(wait_pid as Pid)
        };
        let nohang = options & 1 != 0;

        match self.try_wait(wait_pid) {
            Ok(result) => return Ok(Some(result)),
            Err(err) if err.code == Errno::ECHILD => return Err(err),
            Err(err) if err.code == Errno::EAGAIN && nohang => return Ok(None),
            Err(err) if err.code == Errno::EAGAIN => {}
            Err(err) => return Err(err),
        }

        // No child exited yet, wait.
        let wait_queue = &self.wait_children_queue;
        Ok(Some(wait_queue.wait_until(|| self.try_wait(wait_pid).ok())))
    }

    pub fn reparent_children_to_init(&self) {
        const INIT_PROCESS_ID: Pid = 1;
        if self.pid == INIT_PROCESS_ID || self.children.lock().is_empty() {
            return;
        }

        // Do re-parenting
        let init_process = {
            let process_table = PROCESS_TABLE.lock();
            match process_table.get(&INIT_PROCESS_ID) {
                Some(init) => init.clone(),
                None => return,
            }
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

    /// Exits the process with the raw `waitpid(2)` status.
    pub fn exit(&self, status: u32) {
        if self.is_zombie() {
            return;
        }
        self.file_table.lock().clear();
        self.status.exit(status);
        self.exited.wake_all();
        self.reparent_children_to_init();
        // Wakeup the parent process if it is waiting.
        if let Some(parent) = self.parent_process() {
            parent.wait_children_queue.wake_all();
        }
    }

    pub fn file_table(&self) -> MutexGuard<'_, FileTable> {
        self.file_table.lock()
    }

    pub fn credentials(&self) -> Credentials {
        *self.creds.lock()
    }

    pub fn set_credentials(&self, creds: Credentials) {
        *self.creds.lock() = creds;
    }

    pub fn cwd(&self) -> String {
        self.cwd.lock().clone()
    }

    pub fn set_cwd(&self, cwd: String) {
        *self.cwd.lock() = cwd;
    }

    pub fn umask(&self) -> usize {
        self.umask.load(Ordering::Relaxed)
    }

    pub fn set_umask(&self, mask: usize) {
        self.umask.store(mask, Ordering::Relaxed);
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

    pub fn heap(&self) -> MutexGuard<'_, UserHeap> {
        self.heap.lock()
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

        Err(Error::new(Errno::EAGAIN))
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
                        CpuException::LoadPageFault(address) => {
                            crate::mm::page_fault_handler(
                                &process,
                                address,
                                riscv::register::scause::Exception::LoadPageFault,
                            )
                            .is_ok()
                        }
                        CpuException::StorePageFault(address) => {
                            crate::mm::page_fault_handler(
                                &process,
                                address,
                                riscv::register::scause::Exception::StorePageFault,
                            )
                            .is_ok()
                        }
                        CpuException::InstructionPageFault(address) => {
                            crate::mm::page_fault_handler(
                                &process,
                                address,
                                riscv::register::scause::Exception::InstructionPageFault,
                            )
                            .is_ok()
                        }
                        _ => false,
                    };
                    if !handled {
                        let signal = match exception {
                            CpuException::IllegalInstruction(_) => 4,
                            CpuException::Breakpoint => 5,
                            _ => 11,
                        };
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
    .expect("user task")
    .into()
}

type Pid = usize;

fn alloc_pid() -> Pid {
    static NEXT_PID: AtomicUsize = AtomicUsize::new(1);
    NEXT_PID.fetch_add(1, Ordering::Relaxed)
}
