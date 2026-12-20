#![expect(unused_variables)]

use alloc::{
    sync::{Arc, Weak},
    string::String,
    vec::Vec,
};
use log::debug;
use zerocopy::FromBytes;
use ostd::mm::FallibleVmWrite;

use crate::{
    drivers::blk::SECTOR_SIZE,
    error::{Errno, Error, Result},
    fs::{
        InodeType,
        ext2::{Ext2Bid, Ext2Fs},
        util::sector_ptr::SectorPtr,
    },
};

#[expect(unused)]
pub struct Inode {
    sector_ptr: SectorPtr<RawInode>,

    inode_id: u32,
    type_: InodeType,
    block_group_idx: usize,
    inner: Inner,
    meta: crate::fs::InodeMeta,
    fs: Weak<Ext2Fs>,
}

enum Inner {
    File,
    Directory(Vec<(u32, String)>),
}

impl Inode {
    pub fn new(
        sector_ptr: SectorPtr<RawInode>,
        inode_id: u32,
        block_group_idx: usize,
        fs: Weak<Ext2Fs>,
    ) -> Result<Arc<Self>> {
        let raw_inode: RawInode = sector_ptr.read()?;

        let type_ = match raw_inode.mode & 0xF000 {
            0x4000 => InodeType::Directory,
            0x8000 => InodeType::File,
            0xA000 => InodeType::SymbolLink,
            _ => return Err(Error::new(Errno::ENOSYS)),
        };

        debug!("Inode {} type: {:?}", inode_id, type_);
        debug!("Raw inode data: {:#x?}", raw_inode);

        let inner = match type_ {
            InodeType::Directory => {
                Inner::Directory(read_directory(&raw_inode, fs.upgrade().ok_or_else(|| Error::new(Errno::EIO))?.as_ref())?)
            }
            InodeType::File | InodeType::SymbolLink => Inner::File,
        };

        let inode = Arc::new(Inode {
            inode_id,
            type_,
            block_group_idx,
            inner,
            fs,
            sector_ptr,
            meta: crate::fs::InodeMeta {
                size: raw_inode.size_low as usize,
                links: 1,
                sectors: (raw_inode.size_low as u64).div_ceil(512),
                atime: core::time::Duration::from_secs(raw_inode.atime.into()),
                mtime: core::time::Duration::from_secs(raw_inode.mtime.into()),
                ctime: core::time::Duration::from_secs(raw_inode.ctime.into()),
            },
        });
        Ok(inode)
    }
}

fn read_directory(raw: &RawInode, fs: &Ext2Fs) -> Result<Vec<(u32, String)>> {
    let mut entries = Vec::new();
    let mut block = alloc::vec![0u8; fs.block_size];
    for &pointer in &raw.block_ptrs.direct_pointers {
        if pointer.0 == 0 {
            continue;
        }
        for (index, chunk) in block.chunks_exact_mut(SECTOR_SIZE).enumerate() {
            fs.blk_device.read(fs.bid_to_sector(pointer) + index, chunk.try_into().unwrap())?;
        }
        let mut offset = 0;
        while offset < block.len() {
            let header = block.get(offset..offset + 8).ok_or_else(|| Error::new(Errno::EIO))?;
            let ino = u32::from_le_bytes(header[..4].try_into().unwrap());
            let len = u16::from_le_bytes(header[4..6].try_into().unwrap()) as usize;
            let name_len = header[6] as usize;
            if len < 8 + name_len || len % 4 != 0 || offset + len > block.len() {
                return Err(Error::new(Errno::EIO));
            }
            if ino != 0 {
                let name = core::str::from_utf8(&block[offset + 8..offset + 8 + name_len])
                    .map_err(|_| Error::new(Errno::EIO))?;
                entries.push((ino, String::from(name)));
            }
            offset += len;
        }
    }
    Ok(entries)
}

impl super::super::Inode for Inode {
    fn lookup(&self, name: &str) -> crate::error::Result<alloc::sync::Arc<dyn crate::fs::Inode>> {
        if self.type_ != InodeType::Directory {
            return Err(crate::error::Error::new(crate::error::Errno::ENOTDIR));
        }

        if let Inner::Directory(ref entries) = self.inner {
            for (ino, entry) in entries {
                if entry == name {
                    let fs = self.fs.upgrade().expect("Filesystem has been dropped");
                    let inode = fs.lookup_inode(*ino)?;
                    return Ok(inode);
                }
            }
        }
        Err(crate::error::Error::new(crate::error::Errno::ENOENT))
    }

    fn create(
        &self,
        name: &str,
        type_: InodeType,
    ) -> crate::error::Result<alloc::sync::Arc<dyn crate::fs::Inode>> {
        Err(Error::new(Errno::EROFS))
    }

    fn read_link(&self) -> crate::error::Result<alloc::string::String> {
        Err(Error::new(Errno::ENOSYS))
    }

    fn write_link(&self, target: &str) -> crate::error::Result<()> {
        Err(Error::new(Errno::EROFS))
    }

    fn read_at(
        &self,
        offset: usize,
        mut writer: ostd::mm::VmWriter,
    ) -> crate::error::Result<usize> {
        if self.type_ != InodeType::File {
            return Err(crate::error::Error::new(crate::error::Errno::EISDIR));
        }

        let raw = self.sector_ptr.read()?;
        let fs = self.fs.upgrade().ok_or_else(|| Error::new(Errno::EIO))?;
        let remaining = self.meta.size.saturating_sub(offset).min(writer.avail());
        let mut copied = 0;
        let mut sector = [0; SECTOR_SIZE];
        while copied < remaining {
            let position = offset + copied;
            let index = position / fs.block_size;
            let in_block = position % fs.block_size;
            let in_sector = in_block % SECTOR_SIZE;
            let Some(pointer) = raw.block_ptrs.direct_pointers.get(index) else {
                return if copied == 0 { Err(Error::new(Errno::ENOSYS)) } else { Ok(copied) };
            };
            let size = (SECTOR_SIZE - in_sector).min(remaining - copied);
            if pointer.0 == 0 {
                sector.fill(0);
            } else {
                fs.blk_device.read(fs.bid_to_sector(*pointer) + in_block / SECTOR_SIZE, &mut sector)?;
            }
            writer.write_fallible(&mut ostd::mm::VmReader::from(&sector[in_sector..in_sector + size]))
                .map_err(|_| Error::new(Errno::EFAULT))?;
            copied += size;
        }
        Ok(copied)
    }

    fn write_at(&self, _offset: usize, _reader: ostd::mm::VmReader) -> Result<usize> {
        Err(Error::new(Errno::EROFS))
    }

    fn metadata(&self) -> Result<crate::fs::InodeMeta> {
        Ok(self.meta)
    }

    fn typ(&self) -> InodeType {
        self.type_
    }
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, FromBytes)]
pub(super) struct RawInode {
    /// File mode (type and permissions).
    pub mode: u16,
    /// Low 16 bits of User Id.
    pub uid: u16,
    /// Lower 32 bits of size in bytes.
    pub size_low: u32,
    /// Access time.
    pub atime: u32,
    /// Change time.
    pub ctime: u32,
    /// Modification time.
    pub mtime: u32,
    /// Deletion time.
    pub dtime: u32,
    /// Low 16 bits of Group Id.
    pub gid: u16,
    pub hard_links: u16,
    pub blocks_count: u32,
    /// File flags.
    pub flags: u32,
    /// OS dependent Value 1.
    reserved1: u32,
    /// Pointers to blocks.
    pub block_ptrs: BlockPointers,
    /// File version (for NFS).
    pub generation: u32,
    /// In revision 0, this field is reserved.
    /// In revision 1, File ACL.
    pub file_acl: u32,
    /// In revision 0, this field is reserved.
    /// In revision 1, Upper 32 bits of file size (if feature bit set)
    /// if it's a file, Directory ACL if it's a directory.
    pub size_high: u32,
    /// Fragment address.
    pub frag_addr: u32,
    /// OS dependent 2.
    pub os_dependent_2: OsDependent2,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, FromBytes, Default)]
pub struct BlockPointers {
    direct_pointers: [Ext2Bid; 12],
    single_indirect_pointer: Ext2Bid,
    double_indirect_pointer: Ext2Bid,
    triple_indirect_pointer: Ext2Bid,
}

/// OS dependent 2.
///
/// Here we use the Linux definition.
#[repr(C)]
#[derive(Debug, Clone, Copy, FromBytes, Default)]
pub struct OsDependent2 {
    pub fragment_number: u8,
    pub fragment_size: u8,
    _pad: [u8; 2],
    pub uid_high: u16,
    pub gid_high: u16,
    _reserved: u32,
}
