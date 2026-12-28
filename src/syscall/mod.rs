mod brk;
mod clone;
mod exec;
mod exit;
mod misc;
mod mmap;
mod poll;
mod prlimit;
mod time;
mod uname;
mod wait4;

pub mod vfs;

use alloc::sync::Arc;
use log::debug;
use ostd::arch::cpu::context::UserContext;
use ostd::mm::Vaddr;
use ostd::task::Task;

use crate::error::{Errno, Error, Result};
use crate::process::Process;
use crate::syscall::brk::sys_brk;
use crate::syscall::clone::sys_clone;
use crate::syscall::exec::sys_execve;
use crate::syscall::exit::sys_exit;
use crate::syscall::mmap::{sys_mmap, sys_mprotect, sys_munmap};
use crate::syscall::poll::{sys_poll, sys_ppoll};
use crate::syscall::prlimit::sys_prlimit64;
use crate::syscall::time::sys_clock_gettime;
use crate::syscall::uname::sys_uname;
use crate::syscall::wait4::sys_wait4;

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
    let num = user_context.a7();

    debug!(
        "[pid: {}] syscall num: {}, args: {:x?}",
        current_process.pid(),
        num,
        &args
    );

    let ret: Result<SyscallReturn> = match num {
        // ---- process / memory ----
        93 | 94 => sys_exit(args[0] as u32, current_process),
        220 => sys_clone(
            args[0] as u64,
            args[1] as u64,
            args[2],
            args[3] as u64,
            args[4],
            current_process,
            user_context,
        ),
        221 => sys_execve(args[0], args[1], args[2], current_process, user_context),
        260 => sys_wait4(
            args[0] as i32,
            args[1],
            args[2] as u32,
            args[3],
            current_process,
        ),
        172 | 178 | 96 => Ok(SyscallReturn(current_process.pid() as isize)),
        173 => {
            let ppid = current_process.parent_process().map(|p| p.pid()).unwrap_or(0);
            Ok(SyscallReturn(ppid as isize))
        }
        214 => sys_brk(args[0] as usize, current_process),
        215 => sys_munmap(args[0], args[1], current_process),
        222 => sys_mmap(
            args[0],
            args[1],
            args[2],
            args[3] as u32,
            args[4],
            args[5],
            current_process,
        ),
        226 => sys_mprotect(args[0], args[1], args[2], current_process),
        233 | 227 | 228 | 229 | 230 | 231 => Ok(SyscallReturn(0)),
        124 => {
            Task::yield_now();
            Ok(SyscallReturn(0))
        }
        142 if current_process.pid() == 1 => sys_exit(0, current_process),
        142 => Err(Error::new(Errno::EPERM)),
        261 => sys_prlimit64(
            args[0] as i32,
            args[1] as i32,
            args[2],
            args[3],
            current_process,
        ),

        // ---- file system ----
        56 => vfs::sys_openat(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            current_process,
        ),
        57 => vfs::sys_close(args[0] as i32, current_process),
        59 => vfs::sys_pipe2(args[0], args[1], current_process),
        61 => vfs::sys_getdents64(args[0] as i32, args[1], args[2], current_process),
        62 => vfs::sys_lseek(
            args[0] as i32,
            args[1] as i64,
            args[2],
            current_process,
        ),
        63 => vfs::sys_read(args[0] as i32, args[1], args[2], current_process),
        64 => vfs::sys_write(args[0] as i32, args[1], args[2], current_process),
        65 => vfs::sys_readv(args[0] as i32, args[1], args[2], current_process),
        66 => vfs::sys_writev(args[0] as i32, args[1], args[2], current_process),
        67 => vfs::sys_pread64(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            current_process,
        ),
        68 => vfs::sys_pwrite64(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            current_process,
        ),
        17 => vfs::sys_getcwd(args[0], args[1], current_process),
        23 => vfs::sys_dup(args[0] as i32, current_process),
        24 => vfs::sys_dup3(args[0] as i32, args[1] as i32, args[2], current_process),
        25 => vfs::sys_fcntl(args[0] as i32, args[1], args[2], current_process),
        29 => vfs::sys_ioctl(args[0] as i32, args[1], args[2], current_process),
        34 => vfs::sys_mkdirat(args[0] as i32, args[1], args[2], current_process),
        35 => vfs::sys_unlinkat(args[0] as i32, args[1], args[2], current_process),
        38 => vfs::sys_renameat(
            args[0] as i32,
            args[1],
            args[2] as i32,
            args[3],
            current_process,
        ),
        276 => vfs::sys_renameat(
            args[0] as i32,
            args[1],
            args[2] as i32,
            args[3],
            current_process,
        ),
        43 => vfs::sys_fstatfs(args[0] as i32, args[1], current_process),
        44 => Ok(SyscallReturn(0)),
        45 => vfs::sys_truncate(args[0], args[1], current_process),
        46 => vfs::sys_ftruncate(args[0] as i32, args[1], current_process),
        48 => vfs::sys_access(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            current_process,
        ),
        439 => vfs::sys_access(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            current_process,
        ),
        49 => vfs::sys_chdir(args[0], current_process),
        52 => vfs::sys_fchmod(args[0] as i32, args[1], current_process),
        53 | 452 => vfs::sys_fchmodat(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            current_process,
        ),
        54 => vfs::sys_fchownat(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            args[4],
            current_process,
        ),
        55 => vfs::sys_fchown(
            args[0] as i32,
            args[1],
            args[2],
            current_process,
        ),
        78 => vfs::sys_readlinkat(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            current_process,
        ),
        79 => vfs::sys_newfstatat(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            current_process,
        ),
        80 => vfs::sys_fstat(args[0] as i32, args[1], current_process),
        82 | 83 => vfs::sys_fsync(args[0] as i32, current_process), // fsync/fdatasync
        7 => sys_poll(args[0] as Vaddr, args[1], args[2] as i32, current_process),
        72 => Err(Error::new(Errno::ENOSYS)),
        73 => sys_ppoll(
            args[0] as Vaddr,
            args[1],
            args[2] as Vaddr,
            args[3] as Vaddr,
            current_process,
        ),
        166 => vfs::sys_umask(args[0], current_process),
        167 => vfs::sys_prctl(
            args[0],
            args[1],
            args[2],
            args[3],
            args[4],
            current_process,
        ),
        291 => vfs::sys_statx(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            args[4],
            current_process,
        ),
        437 => vfs::sys_openat2(
            args[0] as i32,
            args[1],
            args[2],
            args[3],
            current_process,
        ),

        // ---- identity ----
        143 => misc::sys_setregid(args[0], args[1], current_process),
        144 => misc::sys_setgid(args[0], current_process),
        145 => misc::sys_setreuid(args[0], args[1], current_process),
        146 => misc::sys_setuid(args[0], current_process),
        147 => misc::sys_setresuid(args[0], args[1], args[2], current_process),
        148 => misc::sys_getresuid(args[0], args[1], args[2], current_process),
        149 => misc::sys_setresgid(args[0], args[1], args[2], current_process),
        150 => misc::sys_getresgid(args[0], args[1], args[2], current_process),
        151 => misc::sys_setresuid(args[0], usize::MAX, usize::MAX, current_process),
        152 => misc::sys_setresgid(args[0], usize::MAX, usize::MAX, current_process),
        174 => misc::sys_getuid(current_process),
        175 => misc::sys_geteuid(current_process),
        176 => misc::sys_getgid(current_process),
        177 => misc::sys_getegid(current_process),

        // ---- time / random / info ----
        106 => misc::sys_time(args[0], current_process),
        113 => sys_clock_gettime(args[0] as i32, args[1], current_process),
        114 => Ok(SyscallReturn(0)),
        160 => sys_uname(args[0], current_process),
        163 => misc::sys_getrlimit(args[0] as i32, args[1], current_process),
        164 => Ok(SyscallReturn(0)),
        165 => misc::sys_getrusage(args[0] as i32, args[1], current_process),
        169 => misc::sys_gettimeofday(args[0], args[1], current_process),
        179 => misc::sys_sysinfo(args[0], current_process),
        278 => misc::sys_getrandom(args[0], args[1], args[2], current_process),
        101 => misc::sys_nanosleep(args[0], args[1], current_process),
        115 => misc::sys_clock_nanosleep(args[0] as i32, args[1], args[2], args[3], current_process),

        // ---- futex / signals / misc process attributes ----
        98 => misc::sys_futex(args[0], args[1], args[2] as u32, args[3], current_process),
        99 => Ok(SyscallReturn(0)),
        100 => Ok(SyscallReturn(0)),
        102 | 103 => Ok(SyscallReturn(0)),
        129 | 130 | 131 => Ok(SyscallReturn(0)),
        132 => Ok(SyscallReturn(0)),
        133 => Err(Error::new(Errno::EINTR)),
        134 => Ok(SyscallReturn(0)),
        135 => Ok(SyscallReturn(0)),
        136 => Ok(SyscallReturn(0)),
        137 => Err(Error::new(Errno::EAGAIN)),
        138 => Ok(SyscallReturn(0)),
        139 => Ok(SyscallReturn(0)),
        153 => misc::sys_times(args[0], current_process),
        155 | 156 | 157 | 154 => Ok(SyscallReturn(0)),
        123 => misc::sys_sched_getaffinity(
            args[0] as i32,
            args[1],
            args[2],
            current_process,
        ),
        293 => Err(Error::new(Errno::ENOSYS)),
        435 => Err(Error::new(Errno::ENOSYS)),
        436 => vfs::sys_close_range(args[0] as i32, args[1] as i32, args[2] as u32, current_process),

        // ---- network: owned by teammate C; expose ENOSYS until then ----
        19 | 20 | 21 | 22 | 198..=212 | 242 | 243 | 269 | 441 => Err(Error::new(Errno::ENOSYS)),

        _ => Err(Error::new(Errno::ENOSYS)),
    };

    match ret {
        Ok(value) => user_context.set_a0(value.0 as usize),
        Err(e) => {
            debug!(
                "[pid: {}] Syscall num: {}, return error: {:?}",
                current_process.pid(),
                num,
                e
            );
            user_context.set_a0(-(e.code()) as usize);
        }
    }
}
