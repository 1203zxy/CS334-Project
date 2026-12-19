use alloc::{sync::Arc, vec};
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

    fn write(&self, mut buf: VmReader) -> Result<usize> {
        let mut buffer = vec![0u8; buf.remain()];
        buf.read_fallible(&mut VmWriter::from(&mut buffer as &mut [u8]))
            .unwrap();

        early_print!("{}", alloc::string::String::from_utf8_lossy(&buffer));

        Ok(buffer.len())
    }
}

pub struct Stderr;

impl FileLike for Stderr {
    fn read(&self, _buf: VmWriter) -> Result<usize> {
        Err(Error::new(Errno::ENOSYS))
    }

    fn write(&self, mut buf: VmReader) -> Result<usize> {
        let mut buffer = vec![0u8; buf.remain()];
        buf.read_fallible(&mut VmWriter::from(&mut buffer as &mut [u8]))
            .unwrap();

        early_print!("{}", alloc::string::String::from_utf8_lossy(&buffer));

        Ok(buffer.len())
    }
}
