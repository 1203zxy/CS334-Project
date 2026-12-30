use alloc::{sync::Arc, vec::Vec};
use log::debug;
use ostd::mm::{FallibleVmRead, Vaddr, VmReader, VmWriter};

use crate::{
    error::{Errno, Error, Result},
    process::Process,
    syscall::SyscallReturn,
};

#[repr(C)]
#[derive(
    Debug,
    Clone,
    Copy,
    zerocopy::FromBytes,
    zerocopy::IntoBytes,
    zerocopy::Immutable,
    zerocopy::KnownLayout,
)]
pub struct IoVec {
    base: Vaddr,
    len: usize,
}

fn vectors(process: &Process, ptr: Vaddr, count: usize) -> Result<(Vec<IoVec>, usize)> {
    if count > 1024 {
        return Err(Error::new(Errno::EINVAL));
    }
    let space = process.memory_space();
    let mut parts = Vec::with_capacity(count);
    let mut total = 0;
    for index in 0..count {
        let addr = ptr
            .checked_add(index * size_of::<IoVec>())
            .ok_or(Error::new(Errno::EFAULT))?;
        let part: IoVec = space
            .vm_space()
            .reader(addr, size_of::<IoVec>())
            .and_then(|mut r| r.read_val())
            .map_err(|_| Error::new(Errno::EFAULT))?;
        if part.len > isize::MAX as usize - total {
            return Err(Error::new(Errno::EINVAL));
        }
        if part.len != 0 {
            total += part.len;
            parts.push(part);
        }
    }
    Ok((parts, total))
}

pub fn sys_readv(fd: i32, ptr: Vaddr, count: usize, p: &Arc<Process>) -> Result<SyscallReturn> {
    let file = super::files::file(p, fd as usize)?;
    let (parts, _) = vectors(p, ptr, count)?;
    let space = p.memory_space();
    let mut outputs = Vec::with_capacity(parts.len());
    for v in parts {
        match space.vm_space().writer(v.base, v.len) {
            Ok(dst) => outputs.push(dst),
            Err(_) if !outputs.is_empty() => break,
            Err(_) => return Err(Error::new(Errno::EFAULT)),
        }
    }
    Ok(SyscallReturn(file.read_vectored(outputs)? as isize))
}

pub fn sys_writev(fd: i32, ptr: Vaddr, count: usize, p: &Arc<Process>) -> Result<SyscallReturn> {
    let file = super::files::file(p, fd as usize)?;
    let (parts, size) = vectors(p, ptr, count)?;
    let space = p.memory_space();
    let vm = space.vm_space();
    if count == 0 {
        return Ok(SyscallReturn(0));
    }
    // One write per message. Bound the staging buffer to one queue;
    // a stream may return a short count but a packet cannot be split.
    if matches!(
        file.special(),
        Some(crate::fs::Special::Pipe(_) | crate::fs::Special::Socket(_))
    ) {
        let packet = file.as_local().is_some_and(|s| s.is_packet());
        let capacity = size.min(crate::fs::local::LIMIT);
        if packet && size > capacity {
            return Err(Error::new(Errno::EMSGSIZE));
        }
        let mut buf = alloc::vec![0; capacity];
        let mut dst = VmWriter::from(buf.as_mut_slice());
        for part in parts {
            if dst.avail() == 0 {
                break;
            }
            let result = vm
                .reader(part.base, part.len)
                .map_err(|_| ())
                .and_then(|mut src| src.read_fallible(&mut dst).map_err(|_| ()));
            if result.is_err() {
                if packet || dst.avail() == capacity {
                    return Err(Error::new(Errno::EFAULT));
                }
                break;
            }
        }
        let n = capacity - dst.avail();
        let written = file.write(VmReader::from(&buf[..n]).to_fallible())?;
        return Ok(SyscallReturn(written as isize));
    }
    let mut total = 0;
    for part in parts {
        let result = vm
            .reader(part.base, part.len)
            .map_err(|_| Error::new(Errno::EFAULT))
            .and_then(|reader| file.write(reader));
        match result {
            Ok(n) => {
                total += n;
                if n < part.len {
                    break;
                }
            }
            Err(_) if total > 0 => break,
            Err(e) => return Err(e),
        }
    }
    Ok(SyscallReturn(total as isize))
}

pub fn sys_write(
    fd: i32,
    buf: Vaddr,
    count: usize,
    current_process: &Arc<Process>,
) -> Result<SyscallReturn> {
    debug!(
        "[SYS_WRITE] Fd: {:?}, buf: {:x?}, count: {:?}",
        fd, buf, count
    );

    let space = current_process.memory_space();
    let reader = space
        .vm_space()
        .reader(buf, count)
        .map_err(|_| Error::new(Errno::EFAULT))?;

    let file = current_process
        .file_table()
        .get(fd)
        .ok_or(Error::new(Errno::EBADF))?
        .file()
        .clone();
    let write_len = file.write(reader)?;

    Ok(SyscallReturn(write_len as _))
}
