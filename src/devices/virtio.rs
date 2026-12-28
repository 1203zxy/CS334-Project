// SPDX-License-Identifier: MPL-2.0
//! Minimal modern VirtIO-MMIO split queue for QEMU virt. One in-flight chain
//! per queue. Device DMA is confined to allocated, owned buffers.

use alloc::vec::Vec;
use core::sync::atomic::{Ordering, fence};
use ostd::{
    io::IoMem,
    mm::{HasDaddr, PAGE_SIZE, VmIo, VmIoOnce, dma::DmaCoherent},
    task::Task,
    timer::Jiffies,
};

const MAGIC: u32 = 0x7472_6976;
const QUEUE_SIZE: u16 = 8;
const DRIVER_OK: u32 = 4;
const FEATURES_OK: u32 = 8;
const ACK_DRIVER: u32 = 3;
const STATUS: usize = 0x70;
// Keep the rings and the request in the same two contiguous DMA pages.
// Reserve room for the used ring header, entries and optional event index.
const BUFFER: usize = 1024;
const BUFFER_SIZE: usize = 2 * PAGE_SIZE - BUFFER;
const _: () = assert!(USED + 6 + 8 * QUEUE_SIZE as usize <= BUFFER);
const AVAIL: usize = 256;
const USED: usize = 512;
const DESCRIPTOR_BYTES: usize = 16;
const REQUEST_TIMEOUT_TICKS: u64 = 3_000;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Error {
    Absent,
    Io,
    Unsupported,
    Bounds,
    Protocol,
    Timeout,
}

type Result<T> = core::result::Result<T, Error>;

#[derive(Clone, Copy)]
pub(crate) struct Buffer {
    pub(crate) offset: usize,
    pub(crate) len: usize,
    pub(crate) writable: bool,
}

impl Buffer {
    pub(crate) const fn input(offset: usize, len: usize) -> Self {
        Self { offset, len, writable: false }
    }

    pub(crate) const fn output(offset: usize, len: usize) -> Self {
        Self { offset, len, writable: true }
    }
}

struct Queue {
    dma: DmaCoherent,
    previous: u16,
    pending: Option<usize>,
}

impl Queue {
    fn new() -> Result<Self> {
        Ok(Self {
            dma: DmaCoherent::alloc(2, true).map_err(|_| Error::Io)?,
            previous: 0,
            pending: None,
        })
    }

    fn submit(&mut self, buffers: &[Buffer]) -> Result<()> {
        if self.pending.is_some() || buffers.is_empty() || buffers.len() > QUEUE_SIZE as usize {
            return Err(Error::Bounds);
        }
        let mut writable_bytes = 0;
        for (i, buffer) in buffers.iter().enumerate() {
            if buffer.len == 0 || buffer.offset.checked_add(buffer.len).is_none_or(|end| end > BUFFER_SIZE) {
                return Err(Error::Bounds);
            }
            let next = i + 1 < buffers.len();
            let daddr = self.dma.daddr() + BUFFER + buffer.offset;
            let flags = u16::from(next) | (u16::from(buffer.writable) << 1);
            let mut descriptor = [0u8; DESCRIPTOR_BYTES];
            descriptor[..8].copy_from_slice(&(daddr as u64).to_le_bytes());
            descriptor[8..12].copy_from_slice(&(buffer.len as u32).to_le_bytes());
            descriptor[12..14].copy_from_slice(&flags.to_le_bytes());
            descriptor[14..].copy_from_slice(&((i + 1) as u16).to_le_bytes());
            self.dma.write_bytes(i * DESCRIPTOR_BYTES, &descriptor).map_err(|_| Error::Io)?;
            if buffer.writable {
                writable_bytes += buffer.len;
            }
        }
        let entry = AVAIL + 4 + 2 * usize::from(self.previous % QUEUE_SIZE);
        self.dma.write_once(entry, &0u16).map_err(|_| Error::Io)?;
        fence(Ordering::Release);
        self.dma.write_once(AVAIL + 2, &self.previous.wrapping_add(1)).map_err(|_| Error::Io)?;
        fence(Ordering::SeqCst);
        self.pending = Some(writable_bytes);
        Ok(())
    }

    fn poll(&mut self) -> Result<Option<usize>> {
        let max_len = self.pending.ok_or(Error::Protocol)?;
        let idx: u16 = self.dma.read_once(USED + 2).map_err(|_| Error::Io)?;
        if idx == self.previous {
            return Ok(None);
        }
        if idx != self.previous.wrapping_add(1) {
            return Err(Error::Protocol);
        }
        fence(Ordering::Acquire);
        let entry = USED + 4 + 8 * usize::from(self.previous % QUEUE_SIZE);
        let id: u32 = self.dma.read_once(entry).map_err(|_| Error::Io)?;
        let len: u32 = self.dma.read_once(entry + 4).map_err(|_| Error::Io)?;
        if id != 0 || len as usize > max_len {
            return Err(Error::Protocol);
        }
        self.previous = idx;
        self.pending = None;
        Ok(Some(len as usize))
    }
}

pub(crate) struct Device {
    pub(crate) io: IoMem,
    pub(crate) irq: u32,
    queues: Vec<Queue>,
}

struct ScannedDevice {
    irq: u32,
    id: u32,
    version: u32,
    io: IoMem,
}

// `IoMem` has no working `Drop` in the pinned OSTD, so acquire every virtio
// MMIO window exactly once and clone handles from this cache afterwards.
static SCANNED: spin::Once<ostd::sync::Mutex<Vec<ScannedDevice>>> = spin::Once::new();

fn scanned_devices() -> &'static ostd::sync::Mutex<Vec<ScannedDevice>> {
    SCANNED.call_once(|| {
        let mut devices = Vec::new();
        for irq in 1..=8 {
            let address = 0x1000_0000 + irq as usize * PAGE_SIZE;
            let Ok(io) = IoMem::acquire(address..address + PAGE_SIZE) else {
                continue;
            };
            let Ok(magic) = io.read_once::<u32>(0) else { continue };
            let Ok(id) = io.read_once::<u32>(8) else { continue };
            let Ok(version) = io.read_once::<u32>(4) else { continue };
            if magic == MAGIC && id != 0 {
                devices.push(ScannedDevice { irq, id, version, io });
            }
        }
        ostd::sync::Mutex::new(devices)
    })
}

impl Device {
    pub(crate) fn find(kind: u32) -> Result<Self> {
        let devices = scanned_devices().lock();
        for device in devices.iter() {
            if device.id == kind {
                if device.version != 2 {
                    return Err(Error::Unsupported);
                }
                return Ok(Self { io: device.io.clone(), irq: device.irq, queues: Vec::new() });
            }
        }
        Err(Error::Absent)
    }

    pub(crate) fn busy(&self, queue: usize) -> bool {
        self.queues.get(queue).is_some_and(|q| q.pending.is_some())
    }

    fn reg(&self, offset: usize) -> Result<u32> {
        self.io.read_once(offset).map_err(|_| Error::Io)
    }

    fn set(&self, offset: usize, value: u32) -> Result<()> {
        self.io.write_once(offset, &value).map_err(|_| Error::Io)
    }

    fn set_address(&self, offset: usize, address: usize) -> Result<()> {
        self.set(offset, address as u32)?;
        self.set(offset + 4, ((address as u64) >> 32) as u32)
    }

    pub(crate) fn start(&mut self, required: u32, count: u16) -> Result<()> {
        self.set(STATUS, 0)?;
        if self.reg(STATUS)? != 0 {
            return Err(Error::Protocol);
        }
        self.set(STATUS, ACK_DRIVER)?;
        self.set(0x14, 0)?;
        if self.reg(0x10)? & required != required {
            return Err(Error::Unsupported);
        }
        self.set(0x14, 1)?;
        if self.reg(0x10)? & 1 == 0 {
            return Err(Error::Unsupported); // VERSION_1
        }
        self.set(0x24, 0)?;
        self.set(0x20, required)?;
        self.set(0x24, 1)?;
        self.set(0x20, 1)?;
        self.set(STATUS, ACK_DRIVER | FEATURES_OK)?;
        if self.reg(STATUS)? & FEATURES_OK == 0 {
            return Err(Error::Unsupported);
        }
        for i in 0..count {
            self.set(0x30, u32::from(i))?;
            if self.reg(0x34)? < u32::from(QUEUE_SIZE) || self.reg(0x44)? != 0 {
                return Err(Error::Protocol);
            }
            let queue = Queue::new()?;
            let base = queue.dma.daddr();
            self.queues.push(queue);
            self.set(0x38, u32::from(QUEUE_SIZE))?;
            self.set_address(0x80, base)?;
            self.set_address(0x90, base + AVAIL)?;
            self.set_address(0xa0, base + USED)?;
            self.set(0x44, 1)?;
        }
        self.set(STATUS, ACK_DRIVER | FEATURES_OK | DRIVER_OK)
    }

    pub(crate) fn put(&self, queue: usize, offset: usize, bytes: &[u8]) -> Result<()> {
        if offset.checked_add(bytes.len()).is_none_or(|end| end > BUFFER_SIZE) {
            return Err(Error::Bounds);
        }
        self.queues[queue].dma.write_bytes(BUFFER + offset, bytes).map_err(|_| Error::Io)
    }

    pub(crate) fn get(&self, queue: usize, offset: usize, bytes: &mut [u8]) -> Result<()> {
        if offset.checked_add(bytes.len()).is_none_or(|end| end > BUFFER_SIZE) {
            return Err(Error::Bounds);
        }
        self.queues[queue].dma.read_bytes(BUFFER + offset, bytes).map_err(|_| Error::Io)
    }

    pub(crate) fn submit(&mut self, queue: usize, buffers: &[Buffer]) -> Result<()> {
        self.queues[queue].submit(buffers)?;
        self.set(0x50, queue as u32)
    }

    pub(crate) fn poll(&mut self, queue: usize) -> Result<Option<usize>> {
        if self.reg(STATUS)? & 64 != 0 {
            return Err(Error::Protocol); // DEVICE_NEEDS_RESET
        }
        self.queues[queue].poll()
    }

    pub(crate) fn wait(&mut self, queue: usize) -> Result<usize> {
        let deadline = Jiffies::elapsed().as_u64() + REQUEST_TIMEOUT_TICKS;
        loop {
            if let Some(len) = self.poll(queue)? {
                return Ok(len);
            }
            if Jiffies::elapsed().as_u64() >= deadline {
                return Err(Error::Timeout);
            }
            Task::yield_now();
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if !self.queues.is_empty() {
            let reset = self.set(STATUS, 0).and_then(|_| self.reg(STATUS));
            if reset != Ok(0) {
                // Do not return memory to the allocator if DMA may still be active.
                core::mem::forget(core::mem::take(&mut self.queues));
            }
        }
    }
}
