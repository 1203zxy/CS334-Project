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

    // fork in glibc adds child TID management flags. The Lab14
    // baseline accepts a private address space and a SIGCHLD wait.
    if child_stack != 0 || clone_flags & !(0x01000000 | 0x00200000 | 0xff) != 0 ||
        clone_flags & 0xff != 17 {
        return Err(Error::new(Errno::ENOSYS));
    }
    let child_process = current_process.fork(&user_context);

    child_process.run();

    Ok(SyscallReturn(child_process.pid() as _))
}
