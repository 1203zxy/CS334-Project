use alloc::sync::Arc;
use log::debug;
use ostd::{mm::Vaddr};
use zerocopy::IntoBytes;

use crate::error::{Errno, Error, Result};
use crate::process::{Process, USER_STACK_SIZE};
use crate::syscall::SyscallReturn;

const RLIM_INFINITY: u64 = u64::MAX;

#[derive(Debug, Clone, Copy, zerocopy::FromBytes, zerocopy::IntoBytes, zerocopy::Immutable, zerocopy::KnownLayout)]
#[repr(C)]
pub struct RLimit64 {
    cur: u64,
    max: u64,
}

pub fn sys_prlimit64(
    pid: i32,
    resource: i32,
    _new_limit: Vaddr,
    old_limit: Vaddr,
    current_process: &Arc<Process>,
) -> Result<SyscallReturn> {
    if pid != 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    if !(0..=15).contains(&resource) {
        return Err(Error::new(Errno::EINVAL));
    }

    debug!(
        "[SYS_PRLIMIT64] pid: {}, resource: {}, new_limit: {:#x}, old_limit: {:#x}",
        pid, resource, _new_limit, old_limit
    );

    let value: usize = USER_STACK_SIZE;
    let rlim = RLimit64 {
        cur: value as u64,
        max: RLIM_INFINITY,
    };

    if old_limit != 0 {
        crate::syscall::vfs::copy_to_user(current_process, old_limit, rlim.as_bytes())?;
    }

    Ok(SyscallReturn(0))
}
