use alloc::sync::Arc;
use log::debug;
use ostd::mm::Vaddr;

use crate::error::{Errno, Error, Result};
use crate::fs::file_table::FileEntry;
use crate::fs::{FileLike, pipe::Pipe};
use crate::process::Process;
use crate::syscall::SyscallReturn;

#[repr(C)]
#[derive(
    Debug,
    Copy,
    Clone,
    zerocopy::FromBytes,
    zerocopy::IntoBytes,
    zerocopy::Immutable,
    zerocopy::KnownLayout,
)]
struct FdPair {
    read_fd: i32,
    write_fd: i32,
}

pub fn sys_pipe2(
    pipe_address: Vaddr,
    flags: i32,
    current_process: &Arc<Process>,
) -> Result<SyscallReturn> {
    debug!(
        "[SYS_PIPE2] address: {:#x}, flags: {:#x}",
        pipe_address, flags
    );

    if flags & !(0x80000 | 0x800) != 0 {
        return Err(Error::new(Errno::EINVAL));
    }
    let (reader, writer) = Pipe::new_pair();

    reader.set_status_flags(flags as u32)?;
    writer.set_status_flags(flags as u32)?;
    let cloexec = flags & 0x80000 != 0;
    let mut read = FileEntry::new(reader);
    let mut write = FileEntry::new(writer);
    read.cloexec = cloexec;
    write.cloexec = cloexec;
    install_pair(pipe_address, read, write, current_process)
}

pub(super) fn install_pair(
    pipe_address: Vaddr,
    read: FileEntry,
    write: FileEntry,
    current_process: &Arc<Process>,
) -> Result<SyscallReturn> {
    let mut file_table = current_process.file_table();
    let read_fd = file_table.insert(read)?;
    let write_fd = match file_table.insert(write) {
        Ok(fd) => fd,
        Err(e) => {
            file_table.close(read_fd);
            return Err(e);
        }
    };
    let space = current_process.memory_space();
    let vm_space = space.vm_space();
    let copied = vm_space
        .writer(pipe_address, size_of::<FdPair>())
        .is_ok_and(|mut writer| writer.write_val(&FdPair { read_fd, write_fd }).is_ok());
    if !copied {
        file_table.close(read_fd);
        file_table.close(write_fd);
        return Err(Error::new(Errno::EFAULT));
    }
    Ok(SyscallReturn(0))
}
