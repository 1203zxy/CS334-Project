// SPDX-License-Identifier: MPL-2.0
//! 学生扩展入口。用原始寄存器值传递参数，用户地址必须经过回退安全的拷贝接口。

use ostd::mm::VmSpace;

const ENOSYS: isize = -38;

/// 数字遵循 Linux RISC-V 的 asm-generic 系统调用表。
/// 成功返回非负原始结果，失败返回负 errno。
pub(crate) struct Call<'a> {
    pub(crate) number: usize,
    pub(crate) args: [usize; 6],
    pub(crate) space: &'a VmSpace,
}

pub(crate) fn dispatch(call: Call<'_>) -> isize {
    match call.number {
        17 | 23..=25 | 34..=38 | 46 | 48 | 56 | 57 | 61..=63 | 65..=68 | 72
        | 78..=82 | 84 => vfs(call),
        93..=101 | 113 | 129..=135 | 144..=151 | 172..=178 | 214 | 215 | 220..=223
        | 226 | 233 | 260 => process(call),
        20..=22 | 198..=212 | 242 => network(call),
        _ => ENOSYS,
    }
}

fn vfs(call: Call<'_>) -> isize {
    // TODO(student): Attach an open-file table to the process. Distinguish
    // descriptor flags from open-file-description state. Route paths through
    // VFS, validate permissions with that process's credentials, and propagate
    // short I/O and backing-device failures. Return matching Linux errno.
    let _ = (call.args, call.space);
    ENOSYS
}

fn process(call: Call<'_>) -> isize {
    // TODO(student): Attach the process and thread state to the current task.
    // Define credential inheritance, address space lifecycle, wait statuses,
    // and supported futex operations. Preserve user register and FPU state.
    let _ = (call.args, call.space);
    ENOSYS
}

fn network(call: Call<'_>) -> isize {
    // TODO(student): Map socket FDs to the TCP layer and provide an epoll
    // registration and wake protocol. Check userspace buffer, socket address,
    // and length before changing shared state.
    let _ = (call.args, call.space);
    ENOSYS
}
