use alloc::sync::Arc;
use log::debug;
use ostd::arch::cpu::context::UserContext;
use ostd::mm::Vaddr;

use crate::error::{Errno, Error, Result};
use crate::process::Process;
use crate::syscall::SyscallReturn;

pub fn sys_clone(
    clone_flags: u64,
    child_stack: u64,
    parent_tidptr: Vaddr,
    tls: u64,
    child_tidptr: Vaddr,
    current_process: &Arc<Process>,
    user_context: &mut UserContext,
) -> Result<SyscallReturn> {
    debug!(
        "[SYS_CLONE] clone_flags: {:#x}, child_stack: {:#x}, parent_tidptr: {:#x}, tls: {:#x}, child_tidptr: {:#x}",
        clone_flags, child_stack, parent_tidptr, tls, child_tidptr
    );

    const VM: u64 = 0x100;
    const FS: u64 = 0x200;
    const FILES: u64 = 0x400;
    const SIGHAND: u64 = 0x800;
    const THREAD: u64 = 0x10000;
    const SYSVSEM: u64 = 0x40000;
    const DETACHED: u64 = 0x400000;
    const SETTLS: u64 = 0x80000;
    const PARENT_SETTID: u64 = 0x100000;
    const CHILD_CLEARTID: u64 = 0x200000;
    const CHILD_SETTID: u64 = 0x1000000;
    const SHARED: u64 = VM | FS | FILES | SIGHAND | THREAD;
    const SUPPORTED: u64 = SHARED
        | SYSVSEM
        | DETACHED
        | SETTLS
        | PARENT_SETTID
        | CHILD_CLEARTID
        | CHILD_SETTID;
    if clone_flags & THREAD != 0 {
        if clone_flags & SHARED != SHARED || child_stack == 0 {
            return Err(Error::new(Errno::EINVAL));
        }
        if clone_flags & !SUPPORTED != 0 {
            return Err(Error::new(Errno::ENOSYS));
        }
        let mut context = user_context.clone();
        context.set_a0(0);
        context.set_sp(child_stack as usize);
        if clone_flags & SETTLS != 0 {
            context.set_tls_pointer(tls as usize);
        }
        let tid = current_process.spawn_thread(
            context,
            (clone_flags & PARENT_SETTID != 0).then_some(parent_tidptr),
            (clone_flags & CHILD_SETTID != 0).then_some(child_tidptr),
            if clone_flags & CHILD_CLEARTID != 0 {
                child_tidptr
            } else {
                0
            },
        )?;
        return Ok(SyscallReturn(tid as isize));
    }

    // fork in glibc adds child TID management flags. The Lab14
    // baseline accepts a private address space and a SIGCHLD wait.
    if child_stack != 0
        || clone_flags & !(0x01000000 | 0x00200000 | 0xff) != 0
        || clone_flags & 0xff != 17
    {
        return Err(Error::new(Errno::ENOSYS));
    }
    let child_process = current_process.fork(&user_context)?;

    child_process.run();

    Ok(SyscallReturn(child_process.pid() as _))
}
