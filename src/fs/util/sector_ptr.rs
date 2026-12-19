use alloc::sync::{Arc, Weak};
use zerocopy::FromBytes;

use crate::drivers::blk::BlockDevice;

pub struct SectorPtr<T: FromBytes> {
    sector: usize,
    offset: usize,
    _marker: core::marker::PhantomData<T>,
    blk_device: Weak<BlockDevice>,
}

impl<T: FromBytes> SectorPtr<T> {
    pub fn new(sector: usize, offset: usize, blk_device: &Arc<BlockDevice>) -> Self {
        SectorPtr {
            sector,
            offset,
            _marker: core::marker::PhantomData,
            blk_device: Arc::downgrade(blk_device),
        }
    }

    pub fn read(&self) -> crate::error::Result<T> {
        let blk_device = self
            .blk_device
            .upgrade()
            .expect("Block device has been dropped");
        blk_device.read_val_offset::<T>(self.sector, self.offset)
    }
}
