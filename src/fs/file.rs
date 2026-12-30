use alloc::{sync::Arc, vec};
use ostd::mm::{FallibleVmRead, VmReader, VmWriter};

use crate::{
    console::{input_ready, receive_byte, write_bytes},
    error::{Errno, Error, Result},
    fs::Inode,
};

pub const POLLIN: i16 = 0x0001;
pub const POLLOUT: i16 = 0x0004;
pub const POLLERR: i16 = 0x0008;
pub const POLLHUP: i16 = 0x0010;
pub const POLLNVAL: i16 = 0x0020;

#[derive(Clone, Copy)]
pub enum Special {
    Pipe(u64),
    Socket(u64),
    Anonymous,
}

// Synthetic inode numbers must not expose kernel addresses.
pub(crate) fn next_io_ino() -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

// Return exactly the prefix delivered before a fault. The caller commits
// that count to the receive queue while still holding its lock.
pub(crate) fn scatter(outputs: &mut [VmWriter], data: &[u8]) -> Result<usize> {
    use ostd::mm::FallibleVmWrite;
    let mut src = VmReader::from(data);
    for dst in outputs {
        if src.remain() == 0 {
            break;
        }
        let before = data.len() - src.remain();
        if let Err((_, partial)) = dst.write_fallible(&mut src) {
            return if before + partial == 0 {
                Err(Error::new(Errno::EFAULT))
            } else {
                Ok(before + partial)
            };
        }
    }
    Ok(data.len() - src.remain())
}

pub trait FileLike: Sync + Send {
    fn special(&self) -> Option<Special> {
        None
    }
    fn available_bytes(&self) -> Result<i32> {
        Err(Error::new(Errno::ENOTTY))
    }

    fn read_vectored(&self, outputs: alloc::vec::Vec<VmWriter>) -> Result<usize> {
        let mut total = 0;
        for dst in outputs {
            let len = dst.avail();
            match self.read(dst) {
                Ok(n) => {
                    total += n;
                    if n < len {
                        break;
                    }
                }
                Err(_) if total > 0 => break,
                Err(e) => return Err(e),
            }
        }
        Ok(total)
    }

    fn commit_sendfile(&self, _start: usize, _end: usize) -> Result<()> {
        Err(Error::new(Errno::ESPIPE))
    }

    fn read(&self, writer: VmWriter) -> Result<usize>;
    fn write(&self, reader: VmReader) -> Result<usize>;

    /// Returns the poll revents currently ready for this file.
    fn poll_ready(&self, _events: i16) -> i16 {
        0
    }

    /// Read/write edge generations and readiness must be sampled under the same lock.
    fn poll_snapshot(&self, mask: i16) -> (i16, [u64; 2]) {
        (self.poll_ready(mask), [0; 2])
    }

    fn as_local(&self) -> Option<&super::local::LocalSocket> { None }

    fn as_socket(&self) -> Option<&crate::net::Socket> { None }

    fn as_epoll(&self) -> Option<&super::epoll::Epoll> { None }

    fn set_status_flags(&self, _flags: u32) -> Result<()> {
        Err(Error::new(Errno::EINVAL))
    }

    fn access_flags(&self) -> u32 { 0 }
    fn seek(&self, _offset: isize, _whence: usize) -> Result<usize> {
        Err(Error::new(Errno::ESPIPE))
    }

    fn as_inode(&self) -> Option<Arc<dyn Inode>> {
        None
    }
}

pub struct Stdin;

impl FileLike for Stdin {
    fn poll_ready(&self, events: i16) -> i16 {
        if events & POLLIN != 0 && input_ready() {
            POLLIN
        } else {
            0
        }
    }

    fn read(&self, mut buf: VmWriter) -> Result<usize> {
        let mut count = 0;
        while buf.avail() != 0 {
            let Some(mut byte) = receive_byte() else {
                ostd::task::Task::yield_now();
                continue;
            };
            if byte == 4 { break; }
            if byte == b'\r' { byte = b'\n'; }
            buf.write_val(&byte).map_err(|_| Error::new(Errno::EFAULT))?;
            count += 1;
            write_bytes(&[byte]);
            if byte == b'\n' { break; }
        }
        Ok(count)
    }

    fn write(&self, _buf: VmReader) -> Result<usize> {
        Err(Error::new(Errno::ENOSYS))
    }
}

pub struct Stdout;

impl FileLike for Stdout {
    fn poll_ready(&self, events: i16) -> i16 {
        events & POLLOUT
    }

    fn read(&self, _buf: VmWriter) -> Result<usize> {
        Err(Error::new(Errno::ENOSYS))
    }

    fn access_flags(&self) -> u32 { 1 }
    fn write(&self, buf: VmReader) -> Result<usize> {
        console_write(buf)
    }
}

pub struct Stderr;

impl FileLike for Stderr {
    fn poll_ready(&self, events: i16) -> i16 {
        events & POLLOUT
    }

    fn read(&self, _buf: VmWriter) -> Result<usize> {
        Err(Error::new(Errno::ENOSYS))
    }

    fn access_flags(&self) -> u32 { 1 }
    fn write(&self, buf: VmReader) -> Result<usize> {
        console_write(buf)
    }
}

fn console_write(mut buf: VmReader) -> Result<usize> {
    let mut chunk = vec![0u8; 4096];
    let mut total = 0;
    while buf.remain() > 0 {
        let want = buf.remain().min(chunk.len());
        let n = match buf.read_fallible(&mut VmWriter::from(&mut chunk[..want])) {
            Ok(n) | Err((_, n)) if n != 0 => n,
            _ if total > 0 => break,
            _ => return Err(Error::new(Errno::EFAULT)),
        };
        write_bytes(&chunk[..n]);
        total += n;
    }
    Ok(total)
}
