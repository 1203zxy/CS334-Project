// SPDX-License-Identifier: MPL-2.0
//! Independent, single-descriptor frames for the two VirtIO-net queues.
//! Block and console devices still use the single-chain Queue API.
use super::*;

pub(crate) const STRIDE: usize = 1536;
pub(crate) const SLOTS: usize = BUFFER_SIZE / STRIDE;
const _: () = assert!(SLOTS > 0 && SLOTS <= QUEUE_SIZE as usize);

pub(crate) struct PacketQueue {
    index: usize,
    writable: bool,
    // Descriptor IDs are independent of the wrapping avail/used ring indices.
    live: u16,
    staged: u16,
    published: u16,
    used: u16,
}

impl PacketQueue {
    pub(crate) fn new(index: usize, writable: bool) -> Self {
        Self {
            index,
            writable,
            live: 0,
            staged: 0,
            published: 0,
            used: 0,
        }
    }

    pub(crate) fn free_slot(&self) -> Option<usize> {
        let slot = (self.live | self.staged).trailing_ones() as usize;
        (slot < SLOTS).then_some(slot)
    }

    pub(crate) fn post(&mut self, dev: &Device, slot: usize, len: usize) -> Result<()> {
        if slot >= SLOTS
            || (self.live | self.staged) & (1 << slot) != 0
            || !(1..=STRIDE).contains(&len)
        {
            return Err(Error::Bounds);
        }
        let dma = &dev.queues[self.index].dma;
        let address = dma.daddr() + BUFFER + slot * STRIDE;
        let mut desc = [0; DESCRIPTOR_BYTES];
        desc[..8].copy_from_slice(&(address as u64).to_le_bytes());
        desc[8..12].copy_from_slice(&(len as u32).to_le_bytes());
        desc[12..14].copy_from_slice(&(u16::from(self.writable) << 1).to_le_bytes());
        dma.write_bytes(slot * DESCRIPTOR_BYTES, &desc)
            .map_err(|_| Error::Io)?;
        let next = self.published.wrapping_add(self.staged.count_ones() as u16);
        let entry = AVAIL + 4 + 2 * usize::from(next % QUEUE_SIZE);
        dma.write_once(entry, &(slot as u16))
            .map_err(|_| Error::Io)?;
        self.staged |= 1 << slot;
        Ok(())
    }

    // Publish the whole batch before the MMIO notification, including a
    // partial batch at the end of each NIC poll.
    pub(crate) fn flush(&mut self, dev: &Device) -> Result<()> {
        if self.staged == 0 {
            return Ok(());
        }
        if dev.reg(STATUS)? & 64 != 0 {
            return Err(Error::Protocol);
        }
        let next = self.published.wrapping_add(self.staged.count_ones() as u16);
        fence(Ordering::Release);
        dev.queues[self.index]
            .dma
            .write_once(AVAIL + 2, &next)
            .map_err(|_| Error::Io)?;
        fence(Ordering::SeqCst);
        self.published = next;
        self.live |= self.staged;
        self.staged = 0;
        dev.set(0x50, self.index as u32)
    }

    pub(crate) fn pop(&mut self, dev: &Device) -> Result<Option<(usize, usize)>> {
        let dma = &dev.queues[self.index].dma;
        let idx: u16 = dma.read_once(USED + 2).map_err(|_| Error::Io)?;
        if idx == self.used {
            return Ok(None);
        }
        if idx.wrapping_sub(self.used) > self.published.wrapping_sub(self.used) {
            return Err(Error::Protocol);
        }
        fence(Ordering::Acquire);
        let entry = USED + 4 + 8 * usize::from(self.used % QUEUE_SIZE);
        let id: u32 = dma.read_once(entry).map_err(|_| Error::Io)?;
        let len: u32 = dma.read_once(entry + 4).map_err(|_| Error::Io)?;
        let slot = id as usize;
        if slot >= SLOTS
            || self.live & (1 << slot) == 0
            || len as usize > STRIDE
            || (!self.writable && len != 0)
        {
            return Err(Error::Protocol);
        }
        self.live &= !(1 << slot);
        self.used = self.used.wrapping_add(1);
        Ok(Some((slot, len as usize)))
    }

    // Backpressure only when every TX buffer is in flight, or during shutdown.
    pub(crate) fn wait_tx(&mut self, dev: &Device, drain: bool) -> Result<()> {
        self.flush(dev)?;
        let deadline = Jiffies::elapsed().as_u64() + REQUEST_TIMEOUT_TICKS;
        while self.live != 0 {
            if self.pop(dev)?.is_none() {
                if !drain && self.free_slot().is_some() {
                    break;
                }
                if Jiffies::elapsed().as_u64() >= deadline {
                    return Err(Error::Timeout);
                }
                Task::yield_now();
            }
        }
        Ok(())
    }
}
