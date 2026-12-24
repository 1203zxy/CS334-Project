use alloc::vec::Vec;
use ostd::sync::Mutex;
use zerocopy::FromBytes;

use crate::{
    devices::{Block, MAX_TRANSFER, SECTOR},
    error::{Errno, Error, Result},
};

pub const SECTOR_SIZE: usize = SECTOR;
const SECTORS_PER_BLOCK: u64 = (MAX_TRANSFER / SECTOR_SIZE) as u64;
const CACHE_SLOTS: usize = 256;

#[derive(Default)]
struct CacheEntry {
    block: Option<u64>,
    bytes: Vec<u8>,
}

impl CacheEntry {
    fn fill(&mut self, block: u64, chunk: &[u8]) {
        self.bytes.clear();
        self.bytes.extend_from_slice(chunk);
        self.block = Some(block);
    }
}

pub struct BlockDevice {
    device: Mutex<Block>,
    // Exclusive to this mount. Only clean, aligned blocks are cached.
    cache: Vec<CacheEntry>,
}

impl BlockDevice {
    pub fn open() -> Result<Self> {
        Block::open()
            .map(|dev| Self {
                device: Mutex::new(dev),
                cache: (0..CACHE_SLOTS).map(|_| CacheEntry::default()).collect(),
            })
            .map_err(|e| match e {
                crate::devices::Error::Absent => Error::new(Errno::ENODEV),
                _ => Error::new(Errno::EIO),
            })
    }

    pub fn read(&self, sector: usize, buffer: &mut [u8; SECTOR_SIZE]) -> Result<()> {
        self.device
            .lock()
            .read_sector(sector as u64, buffer)
            .map_err(|_| Error::new(Errno::EIO))
    }

    pub fn read_val_offset<T: FromBytes>(&self, index: usize, offset: usize) -> Result<T> {
        let mut bytes = [0; SECTOR_SIZE];
        self.read(index, &mut bytes)?;
        let end = offset
            .checked_add(core::mem::size_of::<T>())
            .ok_or_else(|| Error::new(Errno::EIO))?;
        let source = bytes
            .get(offset..end)
            .ok_or_else(|| Error::new(Errno::EIO))?;
        T::read_from_bytes(source).map_err(|_| Error::new(Errno::EIO))
    }

    pub fn read_val<T: FromBytes>(&self, index: usize) -> Result<T> {
        self.read_val_offset(index, 0)
    }
}

use rsext4::{BlockIo, DeviceCapabilities, DeviceGeometry, Ext4Error, Ext4Result, SectorId};

impl BlockDevice {
    fn check(&self, sector: SectorId, count: u32, len: usize) -> Ext4Result<()> {
        if len != count as usize * SECTOR_SIZE
            || sector.checked_add(count)?.raw() > self.device.lock().capacity()
        {
            return Err(Ext4Error::invalid_input());
        }
        Ok(())
    }
}

impl BlockIo for BlockDevice {
    fn geometry(&self) -> DeviceGeometry {
        DeviceGeometry::new(SECTOR_SIZE as u32, self.device.lock().capacity())
    }
    fn capabilities(&self) -> DeviceCapabilities {
        DeviceCapabilities {
            flush: true,
            ..Default::default()
        }
    }
    fn read(&mut self, buffer: &mut [u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        self.check(sector, count, buffer.len())?;
        let mut start = sector.raw();
        for chunk in buffer.chunks_mut(MAX_TRANSFER) {
            let block = start / SECTORS_PER_BLOCK;
            let slot = &mut self.cache[block as usize % CACHE_SLOTS];
            let aligned = chunk.len() == MAX_TRANSFER && start % SECTORS_PER_BLOCK == 0;
            if aligned && slot.block == Some(block) {
                chunk.copy_from_slice(&slot.bytes);
            } else {
                self.device
                    .lock()
                    .read_sectors(start, chunk)
                    .map_err(|_| Ext4Error::io())?;
                if aligned {
                    slot.fill(block, chunk);
                }
            }
            start += (chunk.len() / SECTOR_SIZE) as u64;
        }
        Ok(())
    }
    fn write(&mut self, buffer: &[u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        self.check(sector, count, buffer.len())?;
        let mut start = sector.raw();
        for chunk in buffer.chunks(MAX_TRANSFER) {
            let end = start + (chunk.len() / SECTOR_SIZE) as u64;
            // Invalidate before DMA, including both sides of an unaligned write.
            // Even a failed request may have modified part of the disk.
            for block in start / SECTORS_PER_BLOCK..=(end - 1) / SECTORS_PER_BLOCK {
                let slot = &mut self.cache[block as usize % CACHE_SLOTS];
                if slot.block == Some(block) {
                    slot.block = None;
                }
            }
            self.device
                .lock()
                .write_sectors(start, chunk)
                .map_err(|_| Ext4Error::io())?;
            if chunk.len() == MAX_TRANSFER && start % SECTORS_PER_BLOCK == 0 {
                let block = start / SECTORS_PER_BLOCK;
                self.cache[block as usize % CACHE_SLOTS].fill(block, chunk);
            }
            start = end;
        }
        Ok(())
    }
    fn flush(&mut self) -> Ext4Result<()> {
        self.device.lock().flush().map_err(|_| Ext4Error::io())
    }
}
