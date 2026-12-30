mod files;
mod events;
mod socket;
mod brk;
mod clone;
mod exec;
mod exit;
mod misc;
mod mmap;
mod open;
mod pipe;
mod poll;
mod prlimit;
mod read;
mod time;
mod uname;
pub(crate) mod vfs;
pub(crate) mod futex;
mod wait4;
mod write;

use alloc::sync::Arc;
use log::{debug, info};
use ostd::arch::cpu::context::UserContext;
use ostd::task::Task;

use crate::error::{Errno, Error, Result};
use crate::process::Process;
use crate::syscall::brk::sys_brk;
use crate::syscall::clone::sys_clone;
use crate::syscall::exec::sys_execve;
use crate::syscall::exit::sys_exit;
use crate::syscall::mmap::sys_mmap;
use crate::syscall::pipe::sys_pipe2;
use crate::syscall::prlimit::sys_prlimit64;
use crate::syscall::read::sys_read;
use crate::syscall::time::sys_clock_gettime;
use crate::syscall::uname::sys_uname;
use crate::syscall::wait4::sys_wait4;
use crate::syscall::write::{sys_write, sys_writev};

pub struct SyscallReturn(pub isize);

pub fn handle_syscall(user_context: &mut UserContext, current_process: &Arc<Process>) {
    let args = [
        user_context.a0(),
        user_context.a1(),
        user_context.a2(),
        user_context.a3(),
        user_context.a4(),
        user_context.a5(),
    ];

    info!(
        "[pid: {}] syscall num: {}, args: {:x?}",
        current_process.pid(),
        user_context.a7(),
        &args
    );

    let ret: Result<SyscallReturn> = match user_context.a7() {
        n @ (17 | 23..=25 | 34 | 35 | 38 | 45 | 46 | 48..=50 | 52 | 53 | 61 | 62 | 67 | 68 | 71 | 79 | 80 | 82 | 83 | 148 | 150 | 166 | 174..=177 | 276 | 439) => files::dispatch(n, args, current_process),
        7 => poll::sys_poll(args[0], args[1], args[2] as i32, current_process),
        n @ (19..=22 | 441) => events::dispatch(n, args, current_process),
        72 => poll::sys_pselect6(args, current_process),
        73 => poll::sys_ppoll(args, current_process),
        43 => {
            vfs::copy_to_user(current_process, args[0], &[0u8; 120]).map(|_| SyscallReturn(0))
        }
        44 => {
            current_process
                .file_table()
                .get(args[0] as i32)
                .map(|_| SyscallReturn(0))
                .ok_or_else(|| Error::new(Errno::EBADF))
        }
        29 => sys_ioctl(args[0] as i32, args[1], args[2], current_process),
        59 => sys_pipe2(args[0] as _, args[1] as _, current_process),
        60 => {
            // exit(status) legacy syscall
            sys_exit(args[0] as u32, current_process)
        }
        65 => sys_readv(args[0] as i32, args[1], args[2], current_process),
        66 => sys_writev(args[0] as _, args[1] as _, args[2] as _, current_process),
        78 => files::dispatch(78, args, current_process),
        96 => {
            let thread = crate::process::current_thread();
            thread.clear_tid.store(args[0], core::sync::atomic::Ordering::Release);
            Ok(SyscallReturn(thread.tid as _))
        }
        178 => Ok(SyscallReturn(crate::process::current_thread().tid as _)),
        98 => futex::dispatch(args, current_process),
        99 | 100 | 102 | 103 => misc::sys_noop(),
        101 => misc::sys_nanosleep(args[0], args[1], current_process),
        106 => misc::sys_time(args[0], current_process),
        114 => misc::sys_noop(),
        115 => misc::sys_clock_nanosleep(args[0] as i32, args[1], args[2], args[3], current_process),
        123 => misc::sys_sched_getaffinity(args[0] as i32, args[1], args[2], current_process),
        129..=132 => misc::sys_noop(),
        133 => Err(Error::new(Errno::EINTR)),
        134 if matches!(args[0], 15 | 17) => current_process.service.sigaction(current_process, args),
        134..=136 | 138 => misc::sys_noop(),
        137 => Err(Error::new(Errno::EAGAIN)),
        n @ (143..=147 | 149 | 151 | 152) => misc::sys_set_id(n, &args, current_process),
        153 => misc::sys_times(args[0], current_process),
        154 | 155 => current_process
            .process_group(args[0] as i32, (user_context.a7() == 154).then_some(args[1] as i32))
            .map(|value| SyscallReturn(value as isize)),
        156 | 157 => misc::sys_noop(),
        160 => sys_uname(args[0] as _, current_process),
        163 => misc::sys_getrlimit(args[0] as i32, args[1], current_process),
        164 => misc::sys_noop(),
        165 => misc::sys_getrusage(args[0] as i32, args[1], current_process),
        167 => misc::sys_noop(),
        169 => time::sys_gettimeofday(args[0], args[1], current_process),
        179 => misc::sys_sysinfo(args[0], current_process),
        214 => sys_brk(args[0] as _, current_process),
        215 => mmap::sys_munmap(args[0], args[1], current_process),
        220 => sys_clone(args[0] as _, args[1] as _, args[2] as _, args[3] as _, args[4] as _, current_process, user_context),
        221 => sys_execve(args[0] as _, args[1] as _, args[2] as _, current_process, user_context),
        222 => sys_mmap(args[0] as _, args[1] as _, args[2] as _, args[3] as _, args[4] as _, args[5] as _, current_process),
        226 => mmap::sys_mprotect(args[0], args[1], args[2], current_process),
        233 => Err(Error::new(Errno::ENOSYS)),
        260 => sys_wait4(args[0] as _, args[1] as _, args[2] as u32, args[3] as _, current_process),
        261 => sys_prlimit64(args[0] as _, args[1] as _, args[2] as _, args[3] as _, current_process),
        278 => misc::sys_getrandom(args[0], args[1], args[2], current_process),
        291 => Err(Error::new(Errno::ENOSYS)),
        293 | 435 => Err(Error::new(Errno::ENOSYS)),
        436 => close_range(args[0], args[1], args[2], current_process),
        57 => current_process.file_table().close(args[0] as i32)
            .map(|e| { e.release_locks(current_process.pid()); SyscallReturn(0) }).ok_or_else(|| Error::new(Errno::EBADF)),
        172 => Ok(SyscallReturn(current_process.pid() as _)),
        173 => {
            let ppid = current_process
                .parent_process()
                .and_then(|p| Some(p.pid()))
                .unwrap_or(0);
            Ok(SyscallReturn(ppid as _))
        }
        142 if current_process.pid() == 1 => sys_exit(0, current_process),
        142 => Err(Error::new(Errno::EPERM)),
        63 => sys_read(args[0] as _, args[1] as _, args[2] as _, current_process),
        124 => {
            Task::yield_now();
            Ok(SyscallReturn(0))
        }
        64 => sys_write(args[0] as _, args[1] as _, args[2] as _, current_process),
        93 => {
            crate::process::current_thread().status.store((args[0] & 255) << 8, core::sync::atomic::Ordering::Release);
            Ok(SyscallReturn(0))
        }
        94 => sys_exit(args[0] as u32, current_process),
        113 => sys_clock_gettime(args[0] as _, args[1] as _, current_process),
        56 => open::sys_openat(args[0] as _, args[1] as _, args[2] as _, args[3] as _, current_process),
        n @ (198..=212 | 242) => socket::dispatch(n, args, current_process),
        _ => Err(Error::new(Errno::ENOSYS)),
    };

    match ret {
        Ok(value) => user_context.set_a0(value.0 as usize),
        Err(e) => {
            debug!(
                "[pid: {}] Syscall num: {}, return error: {:?}",
                current_process.pid(),
                user_context.a7(),
                e
            );
            user_context.set_a0(-(e.code()) as usize);
        }
    }
}

fn close_range(
    first: usize,
    last: usize,
    flags: usize,
    process: &Arc<Process>,
) -> Result<SyscallReturn> {
    if flags & !6 != 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    let first = first.min(1024);
    let last = last.min(1023);
    if first > last || first >= 1024 {
        return Ok(SyscallReturn(0));
    }
    let pid = process.pid();
    let mut table = process.file_table();
    for fd in first..=last {
        if let Some(entry) = table.close(fd as i32) {
            entry.release_locks(pid);
        }
    }
    Ok(SyscallReturn(0))
}

fn sys_ioctl(
    fd: i32,
    request: usize,
    arg: usize,
    process: &Arc<Process>,
) -> Result<SyscallReturn> {
    let file = process.file_table().get(fd).ok_or(Error::new(Errno::EBADF))?.file().clone();
    if let Some(socket) = file.as_socket() {
        match request {
            0x541b => vfs::copy_to_user(process, arg, &socket.available()?.to_ne_bytes())?,
            0x5421 => {
                let mut raw = [0; 4];
                vfs::copy_from_user(process, arg, &mut raw)?;
                file.set_status_flags(if i32::from_ne_bytes(raw) != 0 { 0x800 } else { 0 })?;
            }
            _ => return Err(Error::new(Errno::ENOTTY)),
        }
        return Ok(SyscallReturn(0));
    }
    // The course console is not a full terminal.  Report ENOTTY so that
    // programs such as sqlite3 keep non-interactive, machine-readable output
    // instead of switching to line editing or table formatting.
    Err(Error::new(Errno::ENOTTY))
}

fn sys_readv(
    fd: i32,
    iov: usize,
    count: usize,
    process: &Arc<Process>,
) -> Result<SyscallReturn> {
    if count > 1024 {
        return Err(Error::new(Errno::EINVAL));
    }
    let mut total = 0usize;
    for index in 0..count {
        let mut raw = [0u8; 16];
        let slot = iov
            .checked_add(index * 16)
            .ok_or_else(|| Error::new(Errno::EFAULT))?;
        vfs::copy_from_user(process, slot, &mut raw)?;
        let base = u64::from_le_bytes(raw[0..8].try_into().unwrap()) as usize;
        let len = u64::from_le_bytes(raw[8..16].try_into().unwrap()) as usize;
        if len == 0 {
            continue;
        }
        let n = sys_read(fd, base, len, process)?.0 as usize;
        total = total
            .checked_add(n)
            .ok_or_else(|| Error::new(Errno::EFAULT))?;
        if n < len {
            break;
        }
    }
    Ok(SyscallReturn(total as isize))
}
