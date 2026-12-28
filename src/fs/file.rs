use alloc::{sync::Arc, vec};
use ostd::{
    early_print,
    mm::{FallibleVmRead, VmReader, VmWriter},
};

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

pub trait FileLike: Sync + Send {
    fn read(&self, writer: VmWriter) -> Result<usize>;
    fn write(&self, reader: VmReader) -> Result<usize>;

    /// Returns the poll revents currently ready for this file.
    fn poll_ready(&self, _events: i16) -> i16 {
        0
    }

    fn read_with_flags(&self, writer: VmWriter, _nonblock: bool) -> Result<usize> {
        self.read(writer)
    }

    fn write_with_flags(&self, reader: VmReader, _nonblock: bool) -> Result<usize> {
        self.write(reader)
    }

    fn as_inode(&self) -> Option<Arc<dyn Inode>> {
        None
    }

    fn as_file_inode(&self) -> Option<&crate::fs::util::FileInode> {
        None
    }
}

pub struct Stdin;

impl FileLike for Stdin {
    fn poll_ready(&self, events: i16) -> i16 {
        if events & POLLIN != 0 && crate::console::input_ready() {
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

    fn write(&self, mut buf: VmReader) -> Result<usize> {
        let mut buffer = vec![0u8; buf.remain()];
        buf.read_fallible(&mut VmWriter::from(&mut buffer as &mut [u8]))
            .unwrap();

        write_bytes(&buffer);

        Ok(buffer.len())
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

    fn write(&self, mut buf: VmReader) -> Result<usize> {
        let mut buffer = vec![0u8; buf.remain()];
        buf.read_fallible(&mut VmWriter::from(&mut buffer as &mut [u8]))
            .unwrap();

        write_bytes(&buffer);

        Ok(buffer.len())
    }
}
