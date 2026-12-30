mod elf;
mod service;
mod heap;
mod status;
mod thread;
pub(crate) use thread::{Thread, current_thread};

use core::sync::atomic::{AtomicUsize, Ordering};

use alloc::boxed::Box;
use alloc::collections::btree_map::BTreeMap;
use alloc::string::ToString;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use log::debug;
use ostd::arch::cpu::context::UserContext;
use ostd::arch::cpu::context::{CpuException, FpuContext};
use ostd::mm::VmWriter;
use ostd::sync::{Mutex, MutexGuard, WaitQueue};
use ostd::task::{Task, TaskOptions};
use ostd::user::{ReturnReason, UserMode, UserModeHooks};

use spin::Once;

use crate::error::{Errno, Error, Result};
use crate::fs::file_table::FileTable;
use crate::fs::InodeType;
use crate::mm::MemorySpace;
use crate::process::heap::UserHeap;
use crate::process::status::ProcessStatus;
pub const USER_STACK_SIZE: usize = 8192 * 1024; // 8MB

static PROCESS_TABLE: Mutex<BTreeMap<Pid, Arc<Process>>> = Mutex::new(BTreeMap::new());

#[inline]
pub fn current_process() -> Arc<Process> {
    current_thread().process()
}

pub fn process_count() -> usize {
    PROCESS_TABLE.lock().len()
}

/// Read the ELF interpreter image named by PT_INTERP, if the program has one.
fn interpreter_image(
    binary: &[u8],
    fs: &crate::fs::access::FsContext,
) -> Result<Option<Vec<u8>>> {
    let Some(path) = elf::interp_path(binary)? else {
        return Ok(None);
    };
    let name = core::str::from_utf8(&path).map_err(|_| Error::new(Errno::ENOENT))?;
    let root = crate::fs::ROOT
        .get()
        .ok_or_else(|| Error::new(Errno::ENODEV))?
        .root_inode();
    let path = crate::fs::util::PathString::for_user(name.to_string(), fs.cred);
    let node = path.lookup(root)?;
    if node.typ() != InodeType::File {
        return Err(Error::new(Errno::EACCES));
    }
    fs.cred.check(node.as_ref(), 1)?;
    let size = node.size()?;
    if size == 0 || size > 64 * 1024 * 1024 {
        return Err(Error::new(Errno::ENOEXEC));
    }
    let mut raw = Vec::new();
    raw.try_reserve_exact(size)
        .map_err(|_| Error::new(Errno::ENOMEM))?;
    raw.resize(size, 0);
    if node.read_at(0, VmWriter::from(raw.as_mut_slice()).to_fallible())? != size {
        return Err(Error::new(Errno::EIO));
    }
    Ok(Some(raw))
}

fn heap_base(binary: &[u8]) -> usize {
    // ET_DYN images are loaded at PIE_BASE (0x2000_0000); keep the heap
    // above the largest possible PIE image. ET_EXEC images use the fixed heap.
    if binary.len() >= 18 && binary[16] == 3 && binary[17] == 0 {
        0x2400_0000
    } else {
        0x1000_0000
    }
}

pub struct Process {
    // ======================== Basic info of process ===========================
    /// The id of this process.
    pid: Pid,
    pgid: AtomicUsize,
    pub fs: crate::fs::access::FsContext,
    /// Process state
    status: ProcessStatus,
    /// The thread of this process
    task: Once<Arc<Task>>,
    group: thread::Group,
    pub(crate) service: service::Service,
    /// File table
    file_table: Mutex<FileTable>,

    // ======================== Memory management ===============================
    memory_space: ostd::sync::SpinLock<Arc<MemorySpace>>,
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
        let interpreter = interpreter_image(binary, &fs)?;
        let (memory_space, user_context) = elf::create_user_space(
            binary,
            interpreter.as_deref(),
            path,
            args,
            env,
            (fs.cred.uid, fs.cred.uid, fs.cred.gid, fs.cred.gid),
        )?;
        let heap = UserHeap::new_with_base(heap_base(binary), 64 * 1024 * 1024);

        let pid = alloc_pid();
        let process = Arc::new(Process {
            fs,
            pid,
            pgid: AtomicUsize::new(pid),
            status: ProcessStatus::new(),
            task: Once::new(),
            group: thread::Group::new(),
            service: service::Service::new(),
            memory_space: ostd::sync::SpinLock::new(Arc::new(memory_space)),
            heap,
            parent_process: Mutex::new(Weak::new()),
            children: Mutex::new(BTreeMap::new()),
            wait_children_queue: WaitQueue::new(),
            exited: WaitQueue::new(),
            file_table: Mutex::new(FileTable::new_with_standard_io()),
        });

        let task = create_user_task(Thread::leader(&process, FpuContext::new()), Box::new(user_context))?;
        process.task.call_once(|| task);
        process.status.set_runnable();
        PROCESS_TABLE.lock().insert(process.pid(), process.clone());

        Ok(process)
    }

    pub fn fork(self: &Arc<Self>, user_context: &UserContext) -> Result<Arc<Process>> {
        let memory_space = self.memory_space().duplicate()?;

        let user_context = {
            let mut ctx = user_context.clone();
            ctx.set_a0(0);
            ctx
        };

        let child_process = Arc::new(Process {
            service: self.service.fork(),
            pid: alloc_pid(),
            pgid: AtomicUsize::new(self.pgid.load(Ordering::Acquire)),
            status: ProcessStatus::new(),
            task: Once::new(),
            group: thread::Group::new(),
            memory_space: ostd::sync::SpinLock::new(Arc::new(memory_space)),
            heap: self.heap.clone(),
            parent_process: Mutex::new(Arc::downgrade(self)),
            children: Mutex::new(BTreeMap::new()),
            wait_children_queue: WaitQueue::new(),
            exited: WaitQueue::new(),
            file_table: Mutex::new(self.file_table().duplicate()),
            fs: self.fs.fork(),
        });

        let task = create_user_task(Thread::leader(&child_process, current_thread().fpu.lock().clone()), Box::new(user_context))?;
        child_process.task.call_once(|| task);
        child_process.status.set_runnable();

        self.children
            .lock()
            .insert(child_process.pid(), child_process.clone());
        PROCESS_TABLE
            .lock()
            .insert(child_process.pid(), child_process.clone());

        Ok(child_process)
    }

    pub fn exec(&self, binary: &[u8], path: &[u8], args: &[alloc::vec::Vec<u8>],
                env: &[alloc::vec::Vec<u8>]) -> Result<UserContext> {
        if !self.group.single() { return Err(Error::new(Errno::EBUSY)); }
        let interpreter = interpreter_image(binary, &self.fs)?;
        let (mut_space, context) = elf::create_user_space(
            binary,
            interpreter.as_deref(),
            path,
            args,
            env,
            (self.fs.cred.uid, self.fs.cred.uid, self.fs.cred.gid, self.fs.cred.gid),
        )?;
        let space = Arc::new(mut_space);
        space.vm_space().activate();
        *self.memory_space.lock() = space;
        self.service.reset();
        self.heap.reset_to(heap_base(binary), 64 * 1024 * 1024);
        *current_thread().fpu.lock() = FpuContext::new();
        current_thread().clear_tid.store(0, Ordering::Release);
        Ok(context)
    }

    pub fn wait(&self, wait_pid: i32, options: i32) -> Result<Option<(Pid, u32)>> {
        let wait_pid = if wait_pid <= 0 {
            None
        } else {
            Some(wait_pid as Pid)
        };

        match self.try_wait(wait_pid) {
            Ok((pid, exit_code)) => return Ok(Some((pid as Pid, exit_code))),
            Err(err) if err.code == Errno::EAGAIN => {
                if options & 1 != 0 {
                    return Ok(None);
                }
            }
            Err(err) => return Err(err),
        }

        // No child exit, waiting...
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

    fn exit(&self, exit_code: u32) {
        if self.status.is_zombie() {
            return;
        }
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
            parent.service.child_exit(service::ChildExit {
                pid: self.pid,
                uid: self.fs.cred.uid,
                status: exit_code,
            });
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

    // All course processes share one session. A new process group is
    // named after its leader, and fork inherits the caller's group.
    pub fn process_group(&self, pid: i32, set: Option<i32>) -> Result<usize> {
        let pid = if pid == 0 { self.pid } else { pid as usize };
        let table = PROCESS_TABLE.lock();
        let target = table.get(&pid).ok_or(Error::new(Errno::ESRCH))?;
        let Some(group) = set else {
            return Ok(target.pgid.load(Ordering::Acquire));
        };
        if group < 0 {
            return Err(Error::new(Errno::EINVAL));
        }
        if pid != self.pid && target.parent_process().is_none_or(|p| p.pid != self.pid) {
            return Err(Error::new(Errno::ESRCH));
        }
        let group = if group == 0 { pid } else { group as usize };
        if group != pid && !table.values().any(|p| p.pgid.load(Ordering::Acquire) == group) {
            return Err(Error::new(Errno::EPERM));
        }
        target.pgid.store(group, Ordering::Release);
        Ok(0)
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

fn create_user_task(data: Arc<Thread>, user_context: Box<UserContext>) -> Result<Arc<Task>> {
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
        let thread = current_thread();
        let process = thread.process();
        let mut user_mode = UserMode::new(*user_context);
        let mut saved = None;
        while thread.running() && !process.exiting() {
            let memory = process.memory_space();
            thread.fpu.lock().load();
            let why = user_mode.execute(&YieldOnInterrupt(memory.vm_space()));
            thread.fpu.lock().save();
            process.group.record(thread.tid);
            match why {
                ReturnReason::UserException => {
                    let exception = user_mode.context_mut().take_exception().unwrap();
                    let handled = match exception {
                        CpuException::LoadPageFault(address) =>
                            crate::mm::page_fault_handler(&process, address, riscv::register::scause::Exception::LoadPageFault).is_ok(),
                        CpuException::StorePageFault(address) =>
                            crate::mm::page_fault_handler(&process, address, riscv::register::scause::Exception::StorePageFault).is_ok(),
                        CpuException::InstructionPageFault(address) =>
                            crate::mm::page_fault_handler(&process, address, riscv::register::scause::Exception::InstructionPageFault).is_ok(),
                        _ => false,
                    };
                    if !handled {
                        let signal = match exception {
                            CpuException::IllegalInstruction(_) => 4,
                            CpuException::Breakpoint => 5,
                            _ => 11,
                        };
                        process.exit_group(signal);
                    }
                }
                ReturnReason::UserSyscall => {
                    let ctx = user_mode.context_mut();
                    if ctx.a7() == 139 {
                        if let Some((regs, fp)) = saved.take() {
                            *ctx = regs;
                            *thread.fpu.lock() = fp;
                            continue;
                        }
                    }
                    crate::syscall::handle_syscall(ctx, &process);
                    // A successful exec replaces the interrupted image.
                    if saved.is_some() && !Arc::ptr_eq(&memory, &process.memory_space()) {
                        saved = None;
                    }
                }
                ReturnReason::KernelEvent => Task::yield_now(),
            }
            if saved.is_none() && thread.running() && !process.exiting() {
                let term = thread.term_handler.load(Ordering::Relaxed);
                let pending = if term != 0 {
                    thread.term_handler.store(0, Ordering::Relaxed);
                    Some((term, None))
                } else {
                    process.service.take_child().map(|(handler, child)| (handler, Some(child)))
                };
                if let Some((handler, child)) = pending {
                    let ctx = user_mode.context_mut();
                    saved = Some((ctx.clone(), thread.fpu.lock().clone()));
                    if process.service.deliver(&process, ctx, thread.tid, handler, child).is_err() {
                        process.exit_group(11);
                    }
                }
            }
        }
        process.finish_thread(&thread);
    })
    .data(data)
    .build()
    .map(Arc::new).map_err(|_| Error::new(Errno::EAGAIN))
}

type Pid = usize;

fn alloc_pid() -> Pid {
    static NEXT_PID: AtomicUsize = AtomicUsize::new(1);
    NEXT_PID.fetch_add(1, Ordering::Relaxed)
}
