use alloc::{collections::VecDeque, sync::Arc};
use ostd::{
    mm::{VmReader, VmWriter},
    sync::Mutex,
};

use crate::{
    error::{Errno, Error, Result},
    fs::{FileLike, POLLERR, POLLHUP, POLLIN, POLLOUT},
};

const NONBLOCK: u32 = 0x800;

pub struct PipeReader(Arc<Pipe>);
pub struct PipeWriter(Arc<Pipe>);

pub struct Pipe {
    queue: Mutex<State>,
    ino: u64,
}

struct State {
    bytes: VecDeque<u8>,
    nonblock: [bool; 2],
    writer_open: bool,
    reader_open: bool,
    edges: [u64; 2],
}

impl Pipe {
    pub fn new_pair() -> (Arc<PipeReader>, Arc<PipeWriter>) {
        let pipe = Arc::new(Self {
            queue: Mutex::new(State {
                bytes: VecDeque::new(),
                nonblock: [false; 2],
                writer_open: true,
                reader_open: true,
                edges: [0; 2],
            }),
            ino: super::next_io_ino(),
        });
        (
            Arc::new(PipeReader(pipe.clone())),
            Arc::new(PipeWriter(pipe)),
        )
    }
}

impl Drop for PipeWriter {
    fn drop(&mut self) {
        self.0.queue.lock().writer_open = false;
        super::events::notify();
    }
}

impl Drop for PipeReader {
    fn drop(&mut self) {
        self.0.queue.lock().reader_open = false;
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
            if state.nonblock[1]
                && (available == 0
                    || (source.remain() <= 4096 && available < source.remain() && total == 0))
            {
                return if total == 0 {
                    Err(Error::new(Errno::EAGAIN))
                } else {
                    Ok(total)
                };
            }
            let needed = if total == 0 && source.remain() <= 4096 {
                source.remain()
            } else {
                1
            };
            if available < needed {
                drop(state);
                if let Err(e) = super::events::wait_io(|| {
                    let state = self.0.queue.lock();
                    (!state.reader_open || state.nonblock[1] || 65536 - state.bytes.len() >= needed)
                        .then_some(Ok(()))
                }) {
                    return if total > 0 { Ok(total) } else { Err(e) };
                }
                continue;
            }
            let count = source.remain().min(available);
            let was_empty = state.bytes.is_empty();
            let mut copied = 0;
            while copied < count {
                let byte = match source.read_val::<u8>() {
                    Ok(byte) => byte,
                    Err(_) if copied == 0 && total == 0 => {
                        return Err(Error::new(Errno::EFAULT));
                    }
                    Err(_) => break,
                };
                state.bytes.push_back(byte);
                copied += 1;
            }
            if was_empty && copied != 0 {
                state.edges[0] = state.edges[0].wrapping_add(1);
            }
            total += copied;
            drop(state);
            super::events::notify();
            if copied < count {
                break;
            }
        }
        Ok(total)
    }

    fn special(&self) -> Option<super::Special> {
        Some(super::Special::Pipe(self.0.ino))
    }
    fn available_bytes(&self) -> Result<i32> {
        Ok(self.0.queue.lock().bytes.len() as i32)
    }
    fn access_flags(&self) -> u32 {
        1 | if self.0.queue.lock().nonblock[1] {
            NONBLOCK
        } else {
            0
        }
    }
    fn set_status_flags(&self, flags: u32) -> Result<()> {
        self.0.queue.lock().nonblock[1] = flags & NONBLOCK != 0;
        super::events::notify();
        Ok(())
    }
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
        self.read_many(core::slice::from_mut(&mut output))
    }
    fn read_vectored(&self, mut outputs: alloc::vec::Vec<VmWriter>) -> Result<usize> {
        self.read_many(&mut outputs)
    }

    fn write(&self, _reader: VmReader) -> Result<usize> {
        Err(Error::new(Errno::EBADF))
    }

    fn special(&self) -> Option<super::Special> {
        Some(super::Special::Pipe(self.0.ino))
    }
    fn available_bytes(&self) -> Result<i32> {
        Ok(self.0.queue.lock().bytes.len() as i32)
    }
    fn access_flags(&self) -> u32 {
        if self.0.queue.lock().nonblock[0] {
            NONBLOCK
        } else {
            0
        }
    }
    fn set_status_flags(&self, flags: u32) -> Result<()> {
        self.0.queue.lock().nonblock[0] = flags & NONBLOCK != 0;
        super::events::notify();
        Ok(())
    }
}

impl PipeReader {
    fn read_many(&self, outputs: &mut [VmWriter]) -> Result<usize> {
        if outputs.iter().all(|w| w.avail() == 0) {
            return Ok(0);
        }
        super::events::wait_io(|| {
            let mut state = self.0.queue.lock();
            if state.bytes.is_empty() && state.writer_open {
                return state.nonblock[0].then_some(Err(Error::new(Errno::EAGAIN)));
            }
            let full = state.bytes.len() == 65536;
            let mut copied = 0;
            'copy: for output in outputs.iter_mut() {
                while output.avail() != 0 {
                    let Some(byte) = state.bytes.front() else {
                        break 'copy;
                    };
                    if output.write_val(byte).is_err() {
                        if copied == 0 {
                            return Some(Err(Error::new(Errno::EFAULT)));
                        }
                        break 'copy;
                    }
                    state.bytes.pop_front();
                    copied += 1;
                }
            }
            if full && copied != 0 {
                state.edges[1] = state.edges[1].wrapping_add(1);
            }
            Some(Ok(copied))
        })
        .inspect(|_| super::events::notify())
    }
}
