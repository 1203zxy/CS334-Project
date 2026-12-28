use alloc::{collections::VecDeque, sync::Arc};
use ostd::{mm::{VmReader, VmWriter}, sync::{Mutex, WaitQueue}};

use crate::{error::{Errno, Error, Result}, fs::FileLike};

pub struct PipeReader(Arc<Pipe>);
pub struct PipeWriter(Arc<Pipe>);

pub struct Pipe {
    queue: Mutex<State>,
    readable: WaitQueue,
    writable: WaitQueue,
}

struct State {
    bytes: VecDeque<u8>,
    writer_open: bool,
    reader_open: bool,
}

impl Pipe {
    pub fn new_pair() -> (Arc<PipeReader>, Arc<PipeWriter>) {
        let pipe = Arc::new(Self {
            queue: Mutex::new(State { bytes: VecDeque::new(), writer_open: true, reader_open: true }),
            readable: WaitQueue::new(),
            writable: WaitQueue::new(),
        });
        (Arc::new(PipeReader(pipe.clone())), Arc::new(PipeWriter(pipe)))
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        self.0.queue.lock().writer_open = false;
        self.0.readable.wake_all();
    }
}
impl Drop for PipeReader {
    fn drop(&mut self) {
        self.0.queue.lock().reader_open = false;
    }
}
impl FileLike for PipeWriter {
    fn poll_ready(&self, events: i16) -> i16 {
        let state = self.0.queue.lock();
        let mut revents = 0;
        if !state.reader_open {
            revents |= crate::fs::POLLERR;
        } else if events & crate::fs::POLLOUT != 0 && state.bytes.len() < 65536 {
            revents |= crate::fs::POLLOUT;
        }
        revents
    }

    fn read(&self, _writer: VmWriter) -> Result<usize> {
        Err(Error::new(Errno::EBADF))
    }

    fn write(&self, source: VmReader) -> Result<usize> {
        self.write_with_flags(source, false)
    }

    fn write_with_flags(&self, mut source: VmReader, nonblock: bool) -> Result<usize> {
        if nonblock {
            let mut state = self.0.queue.lock();
            if !state.reader_open {
                return Err(Error::new(Errno::EPIPE));
            }
            let available = 65536 - state.bytes.len();
            if available == 0 && source.remain() > 0 {
                return Err(Error::new(Errno::EAGAIN));
            }
            let count = source.remain().min(available);
            for _ in 0..count {
                state
                    .bytes
                    .push_back(source.read_val::<u8>().map_err(|_| Error::new(Errno::EFAULT))?);
            }
            drop(state);
            self.0.readable.wake_all();
            return Ok(count);
        }

        let mut total = 0usize;
        while source.remain() > 0 {
            let mut state = self.0.queue.lock();
            if !state.reader_open {
                if total > 0 {
                    return Ok(total);
                }
                return Err(Error::new(Errno::EPIPE));
            }
            let available = 65536 - state.bytes.len();
            if available == 0 {
                drop(state);
                self.0.writable.wait_until(|| {
                    let state = self.0.queue.lock();
                    (!state.reader_open || state.bytes.len() < 65536).then_some(())
                });
                continue;
            }
            let count = source.remain().min(available);
            for _ in 0..count {
                state
                    .bytes
                    .push_back(source.read_val::<u8>().map_err(|_| Error::new(Errno::EFAULT))?);
            }
            total += count;
            drop(state);
            self.0.readable.wake_all();
        }
        Ok(total)
    }
}
impl FileLike for PipeReader {
    fn poll_ready(&self, events: i16) -> i16 {
        let state = self.0.queue.lock();
        let mut revents = 0;
        if !state.bytes.is_empty() && events & crate::fs::POLLIN != 0 {
            revents |= crate::fs::POLLIN;
        }
        if !state.writer_open {
            revents |= crate::fs::POLLHUP;
        }
        revents
    }

    fn read(&self, output: VmWriter) -> Result<usize> {
        self.read_with_flags(output, false)
    }

    fn read_with_flags(&self, mut output: VmWriter, nonblock: bool) -> Result<usize> {
        if output.avail() == 0 { return Ok(0); }
        if nonblock {
            let mut state = self.0.queue.lock();
            if state.bytes.is_empty() {
                if state.writer_open {
                    return Err(Error::new(Errno::EAGAIN));
                }
                return Ok(0);
            }
            let count = output.avail().min(state.bytes.len());
            for _ in 0..count {
                if output.write_val(state.bytes.front().unwrap()).is_err() {
                    return Err(Error::new(Errno::EFAULT));
                }
                state.bytes.pop_front();
            }
            drop(state);
            self.0.writable.wake_all();
            return Ok(count);
        }
        self.0.readable.wait_until(|| {
            let mut state = self.0.queue.lock();
            if state.bytes.is_empty() && state.writer_open { return None; }
            // Blocking may have run another process on this hart. Restore
            // the caller's page table before copying to its user pointer.
            crate::process::current_process().memory_space().vm_space().activate();
            let count = output.avail().min(state.bytes.len());
            for _ in 0..count {
                if output.write_val(state.bytes.front().unwrap()).is_err() {
                    return Some(Err(Error::new(Errno::EFAULT)));
                }
                state.bytes.pop_front();
            }
            Some(Ok(count))
        })
        .inspect(|_| {
            self.0.writable.wake_all();
        })
    }
    fn write(&self, _reader: VmReader) -> Result<usize> {
        Err(Error::new(Errno::EBADF))
    }
}
