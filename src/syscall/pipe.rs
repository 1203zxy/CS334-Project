use alloc::sync::Arc;
use log::debug;
use ostd::mm::Vaddr;

use crate::error::{Errno, Error, Result};
use crate::fs::file_table::FileEntry;
use crate::fs::pipe::Pipe;
use crate::process::Process;
use crate::syscall::SyscallReturn;

#[repr(C)]
#[derive(Debug, Copy, Clone, zerocopy::FromBytes, zerocopy::IntoBytes, zerocopy::Immutable, zerocopy::KnownLayout)]
struct PipeFds {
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

    let (reader, writer) = Pipe::new_pair();

    let mut file_table = current_process.file_table();
    let cloexec = flags & 0x80000 != 0;
    let mut read = FileEntry::new(reader);
    let mut write = FileEntry::new(writer);
    read.cloexec = cloexec;
    write.cloexec = cloexec;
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
    let copied = vm_space.writer(pipe_address, size_of::<PipeFds>())
        .is_ok_and(|mut writer| writer.write_val(&PipeFds { read_fd, write_fd }).is_ok());
    if !copied {
        file_table.close(read_fd);
        file_table.close(write_fd);
        return Err(Error::new(Errno::EFAULT));
    }
    Ok(SyscallReturn(0))
}
