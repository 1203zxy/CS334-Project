use alloc::sync::Arc;
use log::debug;

use crate::error::Result;
use crate::process::Process;
use crate::syscall::SyscallReturn;

pub fn sys_brk(new_brk: usize, current_process: &Arc<Process>) -> Result<SyscallReturn> {
    let val = if new_brk == 0 { None } else { Some(new_brk) };
    // On an out-of-range or out-of-memory request Linux leaves the break
    // unchanged and returns the current break rather than failing the syscall.
    let ret = current_process
        .heap()
        .brk(val)
        .unwrap_or_else(|| current_process.heap().current_end());
    debug!("[SYS_BRK] new_brk: {:#x?}, return: {:#x}", new_brk, ret);
    Ok(SyscallReturn(ret as _))
}
