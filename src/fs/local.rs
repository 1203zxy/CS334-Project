//! Connected AF_UNIX endpoints. The last descriptor closes its side of the pair.
use super::{FileLike, POLLHUP, POLLIN, POLLOUT, events};
use crate::{
    error::{Errno, Error, Result},
    process::current_process,
};
use alloc::{collections::VecDeque, sync::Arc, vec, vec::Vec};
use core::sync::atomic::{AtomicU32, Ordering};
use ostd::{
    mm::{FallibleVmRead, VmReader, VmWriter},
    sync::Mutex,
};

const NONBLOCK: u32 = 0x800;
pub(crate) const LIMIT: usize = 65536;
#[derive(Default)]
struct Queue {
    data: VecDeque<Vec<u8>>,
    used: usize,
    closed: bool,
    edges: [u64; 2],
}
pub struct LocalSocket {
    queues: Arc<Mutex<[Queue; 2]>>,
    side: usize,
    packet: bool,
    ino: u64,
    flags: AtomicU32,
}
impl LocalSocket {
    pub fn pair(packet: bool, flags: u32) -> [Arc<Self>; 2] {
        let queues = Arc::new(Mutex::new(Default::default()));
        [0, 1].map(|side| {
            Arc::new(Self {
                queues: queues.clone(),
                side,
                packet,
                ino: super::next_io_ino(),
                flags: AtomicU32::new(flags & NONBLOCK),
            })
        })
    }
    fn wait(
        &self,
        nowait: bool,
        mut op: impl FnMut(&mut Queue, &mut Queue) -> Result<Option<usize>>,
    ) -> Result<usize> {
        if nowait || self.access_flags() & NONBLOCK != 0 {
            let mut queues = self.queues.lock();
            let [a, b] = &mut *queues;
            let result = if self.side == 0 { op(a, b) } else { op(b, a) }?;
            let result = result.ok_or(Error::new(Errno::EAGAIN))?;
            drop(queues);
            events::notify();
            return Ok(result);
        }
        let result = events::wait(&current_process(), None, || {
            let mut queues = self.queues.lock();
            let [a, b] = &mut *queues;
            if self.side == 0 { op(a, b) } else { op(b, a) }
        })?
        .ok_or(Error::new(Errno::EAGAIN))?;
        events::notify();
        Ok(result)
    }
    pub fn send(&self, mut src: VmReader, nowait: bool) -> Result<usize> {
        let size = src.remain();
        if self.packet && size > LIMIT {
            return Err(Error::new(Errno::EMSGSIZE));
        }
        if size == 0 && !self.packet {
            return Ok(0);
        }
        self.wait(nowait, |_, peer| {
            if peer.closed {
                return Err(Error::new(Errno::EPIPE));
            }
            let n = size.min(LIMIT - peer.used);
            if peer.used == LIMIT || (self.packet && n < size) {
                return Ok(None);
            }
            let mut buf = vec![0; n];
            src.read_fallible(&mut VmWriter::from(buf.as_mut_slice()))
                .map_err(|_| Error::new(Errno::EFAULT))?;
            if peer.data.is_empty() {
                peer.edges[0] = peer.edges[0].wrapping_add(1);
            }
            peer.used += n.max(1);
            peer.data.push_back(buf);
            Ok(Some(n))
        })
    }
    pub fn receive(&self, mut dst: VmWriter, nowait: bool, peek: bool) -> Result<usize> {
        self.receive_many(core::slice::from_mut(&mut dst), nowait, peek)
    }
    pub fn is_packet(&self) -> bool {
        self.packet
    }

    fn receive_many(&self, dst: &mut [VmWriter], nowait: bool, peek: bool) -> Result<usize> {
        if dst.iter().all(|w| w.avail() == 0) {
            return Ok(0);
        }
        self.wait(nowait, |local, peer| {
            if local.data.is_empty() {
                return Ok(peer.closed.then_some(0));
            }
            let mut total = 0;
            for buf in &local.data {
                let n = match super::scatter(dst, buf) {
                    Ok(n) => n,
                    Err(_) if total > 0 => break,
                    Err(e) => return Err(e),
                };
                total += n;
                if self.packet || n < buf.len() {
                    break;
                }
            }
            if !peek {
                if local.used == LIMIT {
                    peer.edges[1] = peer.edges[1].wrapping_add(1);
                }
                if self.packet {
                    if let Some(buf) = local.data.pop_front() {
                        local.used -= buf.len().max(1);
                    }
                } else {
                    let mut remaining = total;
                    while let Some(buf) = local.data.front_mut() {
                        if remaining < buf.len() {
                            buf.drain(..remaining);
                            break;
                        }
                        remaining -= buf.len();
                        local.data.pop_front();
                    }
                    local.used -= total;
                }
            }
            Ok(Some(total))
        })
    }
}
impl Drop for LocalSocket {
    fn drop(&mut self) {
        self.queues.lock()[self.side].closed = true;
        events::notify();
    }
}
impl FileLike for LocalSocket {
    fn special(&self) -> Option<super::Special> {
        Some(super::Special::Socket(self.ino))
    }
    fn available_bytes(&self) -> Result<i32> {
        let queues = self.queues.lock();
        let q = &queues[self.side];
        // Queue accounting charges one byte for an empty packet.
        let bytes = if self.packet {
            q.data.iter().map(Vec::len).sum()
        } else {
            q.used
        };
        Ok(bytes as i32)
    }
    fn read_vectored(&self, mut dst: Vec<VmWriter>) -> Result<usize> {
        self.receive_many(&mut dst, false, false)
    }
    fn as_local(&self) -> Option<&LocalSocket> {
        Some(self)
    }
    fn access_flags(&self) -> u32 {
        2 | self.flags.load(Ordering::Relaxed)
    }
    fn set_status_flags(&self, flags: u32) -> Result<()> {
        self.flags.store(flags & NONBLOCK, Ordering::Relaxed);
        Ok(())
    }
    fn read(&self, dst: VmWriter) -> Result<usize> {
        self.receive(dst, false, false)
    }
    fn write(&self, src: VmReader) -> Result<usize> {
        self.send(src, false)
    }
    fn poll_ready(&self, mask: i16) -> i16 {
        self.poll_snapshot(mask).0
    }
    fn poll_snapshot(&self, mask: i16) -> (i16, [u64; 2]) {
        let pair = self.queues.lock();
        let local = &pair[self.side];
        let peer = &pair[1 - self.side];
        let mut ready = 0;
        if !local.data.is_empty() || peer.closed {
            ready |= POLLIN;
        }
        if peer.used < LIMIT {
            ready |= POLLOUT;
        }
        (
            (ready & mask) | if peer.closed { POLLHUP } else { 0 },
            local.edges,
        )
    }
}
