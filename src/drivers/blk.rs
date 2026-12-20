use ostd::sync::Mutex;
use zerocopy::FromBytes;

use crate::{
    devices::Block,
    error::{Errno, Error, Result},
};

pub const SECTOR_SIZE: usize = 512;

pub struct BlockDevice(Mutex<Block>);

impl BlockDevice {
    pub fn open() -> Result<Self> {
        Block::open()
            .map(|dev| Self(Mutex::new(dev)))
            .map_err(|e| match e {
                crate::devices::Error::Absent => Error::new(Errno::ENODEV),
                _ => Error::new(Errno::EIO),
            })
    }

    pub fn read(&self, sector: usize, buffer: &mut [u8; SECTOR_SIZE]) -> Result<()> {
        self.0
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
            || sector.checked_add(count)?.raw() > self.0.lock().capacity()
        {
            return Err(Ext4Error::invalid_input());
        }
        Ok(())
    }
}

impl BlockIo for BlockDevice {
    fn geometry(&self) -> DeviceGeometry {
        DeviceGeometry::new(SECTOR_SIZE as u32, self.0.lock().capacity())
    }
    fn capabilities(&self) -> DeviceCapabilities {
        DeviceCapabilities {
            flush: true,
            ..Default::default()
        }
    }
    fn read(&mut self, buffer: &mut [u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        self.check(sector, count, buffer.len())?;
        let mut dev = self.0.lock();
        for (i, chunk) in buffer.chunks_exact_mut(SECTOR_SIZE).enumerate() {
            dev.read_sector(sector.raw() + i as u64, chunk)
                .map_err(|_| Ext4Error::io())?;
        }
        Ok(())
    }
    fn write(&mut self, buffer: &[u8], sector: SectorId, count: u32) -> Ext4Result<()> {
        self.check(sector, count, buffer.len())?;
        let mut dev = self.0.lock();
        for (i, chunk) in buffer.chunks_exact(SECTOR_SIZE).enumerate() {
            dev.write_sector(sector.raw() + i as u64, chunk)
                .map_err(|_| Ext4Error::io())?;
        }
        Ok(())
    }
    fn flush(&mut self) -> Ext4Result<()> {
        self.0.lock().flush().map_err(|_| Ext4Error::io())
    }
}
