use alloc::{collections::VecDeque, sync::Arc};
use ostd::{
    mm::{VmReader, VmWriter},
    sync::{Mutex, WaitQueue},
};

use crate::{
    error::{Errno, Error, Result},
    fs::{FileLike, POLLERR, POLLHUP, POLLIN, POLLOUT},
};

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
    edges: [u64; 2],
}

impl Pipe {
    pub fn new_pair() -> (Arc<PipeReader>, Arc<PipeWriter>) {
        let pipe = Arc::new(Self {
            queue: Mutex::new(State {
                bytes: VecDeque::new(),
                writer_open: true,
                reader_open: true,
                edges: [0; 2],
            }),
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
        super::events::notify();
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        self.0.queue.lock().reader_open = false;
        self.0.writable.wake_all();
        super::events::notify();
    }
}

impl FileLike for PipeWriter {
    fn poll_ready(&self, events: i16) -> i16 {
        self.poll_snapshot(events).0
    }

    fn poll_snapshot(&self, events: i16) -> (i16, [u64; 2]) {
        let state = self.0.queue.lock();
        let mut revents = 0;
        if !state.reader_open {
            revents |= POLLERR;
        } else if events & POLLOUT != 0 && state.bytes.len() < 65536 {
            revents |= POLLOUT;
        }
        (revents, state.edges)
    }

    fn read(&self, _writer: VmWriter) -> Result<usize> {
        Err(Error::new(Errno::EBADF))
    }

    fn write(&self, mut source: VmReader) -> Result<usize> {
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
            if state.bytes.is_empty() {
                state.edges[0] = state.edges[0].wrapping_add(1);
            }
            for _ in 0..count {
                state
                    .bytes
                    .push_back(source.read_val::<u8>().map_err(|_| Error::new(Errno::EFAULT))?);
            }
            total += count;
            drop(state);
            self.0.readable.wake_all();
            super::events::notify();
        }
        Ok(total)
    }

    fn access_flags(&self) -> u32 { 1 }
}

impl FileLike for PipeReader {
    fn poll_ready(&self, events: i16) -> i16 {
        self.poll_snapshot(events).0
    }

    fn poll_snapshot(&self, events: i16) -> (i16, [u64; 2]) {
        let state = self.0.queue.lock();
        let mut revents = 0;
        if !state.bytes.is_empty() && events & POLLIN != 0 {
            revents |= POLLIN;
        }
        if !state.writer_open {
            revents |= POLLHUP;
        }
        (revents, state.edges)
    }

    fn read(&self, mut output: VmWriter) -> Result<usize> {
        if output.avail() == 0 {
            return Ok(0);
        }
        self.0
            .readable
            .wait_until(|| {
                let mut state = self.0.queue.lock();
                if state.bytes.is_empty() && state.writer_open {
                    return None;
                }
                // Blocking may have run another process on this hart. Restore
                // the caller's page table before copying to its user pointer.
                crate::process::current_process()
                    .memory_space()
                    .vm_space()
                    .activate();
                let count = output.avail().min(state.bytes.len());
                if state.bytes.len() == 65536 && count != 0 {
                    state.edges[1] = state.edges[1].wrapping_add(1);
                }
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
                super::events::notify();
            })
    }

    fn write(&self, _reader: VmReader) -> Result<usize> {
        Err(Error::new(Errno::EBADF))
    }

    fn access_flags(&self) -> u32 { 0 }
}
