use alloc::sync::Arc;
use log::debug;
use ostd::mm::Vaddr;

use crate::error::{Errno, Error, Result};
use crate::process::Process;
use crate::syscall::SyscallReturn;

pub fn sys_wait4(
    wait_pid: i32,
    exit_status_ptr: Vaddr,
    wait_options: u32,
    rusage_addr: Vaddr,
    current_process: &Arc<Process>,
) -> Result<SyscallReturn> {
    debug!(
        "[SYS_WAIT4] Wait pid: {:?}, exit_status_ptr: {:x?}, wait_options: {:x?}, rusage_addr: {:x?}",
        wait_pid, exit_status_ptr, wait_options, rusage_addr
    );

    let Some((pid, exit_code)) = current_process.wait(wait_pid, wait_options as i32)? else {
        return Ok(SyscallReturn(0));
    };

    if exit_status_ptr != 0 || rusage_addr != 0 {
        // While this task slept in `wait`, the exiting child may have left its
        // own address space active on this CPU.  `VmSpace::writer` validates
        // that the calling task's memory space is active, so restore our own
        // address space before writing the wait status back.
        let space = current_process.memory_space();
        space.vm_space().activate();
    }
    if exit_status_ptr != 0 {
        let bytes = exit_code.to_le_bytes();
        crate::syscall::vfs::copy_to_user(current_process, exit_status_ptr, &bytes)?;
    }
    if rusage_addr != 0 {
        // struct rusage is 144 bytes on riscv64; the kernel does not account
        // per-process usage yet, but invalid user pointers must still fault.
        crate::syscall::vfs::copy_to_user(current_process, rusage_addr, &[0u8; 144])?;
    }
    Ok(SyscallReturn(pid as _))
}
