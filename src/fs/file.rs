use alloc::sync::Arc;
use ostd::{
    early_print,
    mm::{FallibleVmRead, VmReader, VmWriter},
};

use crate::{
    console::receive_byte,
    error::{Errno, Error, Result},
    fs::Inode,
};

pub trait FileLike: Sync + Send {
    fn read(&self, writer: VmWriter) -> Result<usize>;
    fn write(&self, reader: VmReader) -> Result<usize>;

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
    fn read(&self, mut buf: VmWriter) -> Result<usize> {
        let mut count = 0;
        while buf.avail() != 0 {
            let Some(mut byte) = receive_byte() else {
                ostd::task::Task::yield_now();
                continue;
            };
            if byte == 4 { break; }
            if byte == b'\r' { byte = b'\n'; }
            crate::process::current_process().memory_space().vm_space().activate();
            buf.write_val(&byte).map_err(|_| Error::new(Errno::EFAULT))?;
            count += 1;
            early_print!("{}", char::from(byte));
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
    fn read(&self, _buf: VmWriter) -> Result<usize> {
        Err(Error::new(Errno::ENOSYS))
    }

    fn access_flags(&self) -> u32 { 1 }
    fn write(&self, buf: VmReader) -> Result<usize> {
        console_write(buf)
    }
}

fn console_write(mut buf: VmReader) -> Result<usize> {
    let mut chunk = [0u8; 512];
    let mut total = 0;
    while buf.remain() > 0 {
        let n = match buf.read_fallible(&mut VmWriter::from(&mut chunk[..])) {
            Ok(n) | Err((_, n)) if n != 0 => n,
            _ if total > 0 => break,
            _ => return Err(Error::new(Errno::EFAULT)),
        };
        early_print!("{}", alloc::string::String::from_utf8_lossy(&chunk[..n]));
        total += n;
    }
    Ok(total)
}
