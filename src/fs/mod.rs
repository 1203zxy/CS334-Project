#![expect(unused)]

pub mod access;
pub mod ext2;
pub mod ext4;
pub mod locks;
use access::{Credentials, Permissions};
mod file;
pub use file::Special;
pub(crate) use file::{next_io_ino, scatter};
pub mod events;
pub mod eventfd;
pub mod epoll;
pub mod file_table;
pub mod pipe;
pub mod local;
pub mod ramfs;
mod regression;
pub mod util;

use crate::error::{Errno, Error, Result};
use core::{ffi::CStr, time::Duration};

use alloc::{boxed::Box, string::String, sync::Arc};
pub use file::{
    FileLike, Stderr, Stdin, Stdout, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT,
};
use ostd::{
    early_println,
    mm::{VmReader, VmWriter},
};
use spin::Once;

pub static ROOT: Once<Box<dyn FileSystem>> = Once::new();

pub static EXT2_FS: Once<Arc<dyn FileSystem>> = Once::new();

pub fn init() {
    if ostd::boot::boot_info()
        .kernel_cmdline
        .split_ascii_whitespace()
        .any(|arg| arg == "fs.regression=1")
    {
        regression::run().expect("RamFS regression");
        early_println!("RamFS regression passed");
    }
    ROOT.call_once(|| {
        let ramfs = ramfs::RamFS::new();
        Box::new(ramfs) as Box<dyn FileSystem>
    });

    if let Ok(device) = crate::drivers::blk::BlockDevice::open() {
        if let Ok(fs) = ext2::Ext2Fs::new(Arc::new(device)) {
            EXT2_FS.call_once(|| fs as Arc<dyn FileSystem>);
            early_println!("LAB14 ext2 mounted (read-only)");
        }
    }
}

pub trait FileSystem: Send + Sync {
    fn name(&self) -> &str;

    fn root_inode(&self) -> Arc<dyn Inode>;
}

pub trait Inode: Send + Sync + core::any::Any {
    fn device_id(&self) -> u64 {
        if self.read_only() { 2 } else { 1 }
    }
    fn permissions(&self) -> Result<Permissions> {
        Ok(Permissions {
            owner: Credentials::default(),
            mode: 0o555,
        })
    }
    fn chmod(&self, _mode: u32) -> Result<()> {
        Err(Error::new(Errno::EROFS))
    }
    fn create_with(
        &self,
        _name: &str,
        _typ: InodeType,
        _perm: Permissions,
    ) -> Result<Arc<dyn Inode>> {
        Err(Error::new(Errno::EROFS))
    }
    fn sync(&self, _data_only: bool) -> Result<()> {
        Err(Error::new(Errno::EROFS))
    }
    fn locks(&self) -> Option<&locks::Locks> {
        None
    }
    fn read_only(&self) -> bool {
        true
    }
    fn ino(&self) -> u64 {
        0
    }
    fn truncate(&self, _len: usize) -> Result<()> {
        Err(Error::new(Errno::EROFS))
    }
    fn unlink(&self, _name: &str, _directory: bool) -> Result<()> {
        Err(Error::new(Errno::EROFS))
    }
    fn rename(&self, _name: &str, _dest: Arc<dyn Inode>, _new: &str) -> Result<()> {
        Err(Error::new(Errno::EROFS))
    }
    fn entries(&self) -> Result<alloc::vec::Vec<(String, InodeType)>> {
        Err(Error::new(Errno::ENOSYS))
    }
    fn append(&self, _reader: VmReader) -> Result<(usize, usize)> {
        Err(Error::new(Errno::EROFS))
    }

    fn lookup(&self, name: &str) -> Result<Arc<dyn Inode>>;
    fn create(&self, name: &str, type_: InodeType) -> Result<Arc<dyn Inode>>;

    fn read_link(&self) -> Result<String>;
    fn write_link(&self, target: &str) -> Result<()>;

    fn read_at(&self, offset: usize, writer: VmWriter) -> Result<usize>;
    fn write_at(&self, offset: usize, reader: VmReader) -> Result<usize>;
    fn metadata(&self) -> Result<InodeMeta>;
    fn size(&self) -> Result<usize> {
        Ok(self.metadata()?.size)
    }

    fn typ(&self) -> InodeType;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InodeType {
    File,
    Directory,
    SymbolLink,
}

#[derive(Clone, Copy, Default)]
pub struct InodeMeta {
    /// File size
    pub size: usize,
    pub links: u32,
    pub sectors: u64,
    /// Last access time
    pub atime: Duration,
    /// Last modification time
    pub mtime: Duration,
    /// Last status change time
    pub ctime: Duration,
}
