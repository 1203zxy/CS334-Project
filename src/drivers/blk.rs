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
        Block::open().map(|dev| Self(Mutex::new(dev))).map_err(|_| Error::new(Errno::ENODEV))
    }

    pub fn read(&self, sector: usize, buffer: &mut [u8; SECTOR_SIZE]) -> Result<()> {
        self.0.lock().read_sector(sector as u64, buffer).map_err(|_| Error::new(Errno::EIO))
    }

    pub fn read_val_offset<T: FromBytes>(&self, index: usize, offset: usize) -> Result<T> {
        let mut bytes = [0; SECTOR_SIZE];
        self.read(index, &mut bytes)?;
        let end = offset.checked_add(core::mem::size_of::<T>()).ok_or_else(|| Error::new(Errno::EIO))?;
        let source = bytes.get(offset..end).ok_or_else(|| Error::new(Errno::EIO))?;
        T::read_from_bytes(source).map_err(|_| Error::new(Errno::EIO))
    }

    pub fn read_val<T: FromBytes>(&self, index: usize) -> Result<T> {
        self.read_val_offset(index, 0)
    }
}
