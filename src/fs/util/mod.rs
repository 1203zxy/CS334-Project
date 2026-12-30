pub mod sector_ptr;
use super::{FileLike, Inode, InodeType};
use crate::error::{Errno, Error, Result};
use alloc::{string::String, sync::Arc};
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};

pub const O_APPEND: u32 = 1 << 10;
pub const O_NONBLOCK: u32 = 1 << 11;
const MUTABLE_FLAGS: u32 = O_APPEND | O_NONBLOCK;

pub struct FileInode {
    inode: Arc<dyn Inode>,
    position: ostd::sync::Mutex<usize>,
    readable: bool,
    writable: bool,
    // Shared by dup/fork. Access mode is immutable and CLOEXEC lives in FileEntry.
    status: AtomicU32,
}
impl FileInode {
    pub fn open(inode: Arc<dyn Inode>, readable: bool, writable: bool, flags: u32) -> Self {
        Self {
            inode,
            position: ostd::sync::Mutex::new(0),
            readable,
            writable,
            status: AtomicU32::new(flags & MUTABLE_FLAGS),
        }
    }
}
impl FileLike for FileInode {
    fn poll_ready(&self, events: i16) -> i16 {
        // Regular file I/O does not wait for a peer, even at EOF.
        events & (super::POLLIN | super::POLLOUT)
    }

    fn read(&self, writer: ostd::mm::VmWriter) -> Result<usize> {
        if !self.readable {
            return Err(Error::new(Errno::EBADF));
        }
        let mut pos = self.position.lock();
        let n = self.inode.read_at(*pos, writer)?;
        *pos += n;
        Ok(n)
    }
    fn write(&self, reader: ostd::mm::VmReader) -> Result<usize> {
        if !self.writable {
            return Err(Error::new(Errno::EBADF));
        }
        let mut pos = self.position.lock();
        if self.status.load(Relaxed) & O_APPEND != 0 {
            let (n, end) = self.inode.append(reader)?;
            if n > 0 {
                *pos = end
            }
            return Ok(n);
        }
        let n = self.inode.write_at(*pos, reader)?;
        *pos += n;
        Ok(n)
    }
    fn seek(&self, offset: isize, whence: usize) -> Result<usize> {
        let mut pos = self.position.lock();
        let base = match whence {
            0 => 0,
            1 => *pos,
            2 => self.inode.size()?,
            _ => return Err(Error::new(Errno::EINVAL)),
        };
        *pos = base
            .checked_add_signed(offset)
            .filter(|&p| p <= isize::MAX as usize)
            .ok_or(Error::new(Errno::EINVAL))?;
        Ok(*pos)
    }
    fn access_flags(&self) -> u32 {
        (match (self.readable, self.writable) {
            (true, true) => 2,
            (false, true) => 1,
            _ => 0,
        }) | self.status.load(Relaxed)
    }
    fn set_status_flags(&self, flags: u32) -> Result<()> {
        self.status.store(flags & MUTABLE_FLAGS, Relaxed);
        Ok(())
    }
    fn as_inode(&self) -> Option<Arc<dyn Inode>> {
        Some(self.inode.clone())
    }
}

use super::access::Credentials;
pub struct PathString(String, Credentials);
impl PathString {
    pub fn new(path: String) -> Self {
        Self(path, Credentials::default())
    }
    pub fn for_user(path: String, cred: Credentials) -> Self {
        Self(path, cred)
    }
    pub fn trailing_slash(&self) -> bool {
        self.0.ends_with('/')
    }
    fn validate(&self) -> Result<()> {
        if self.0.is_empty() {
            return Err(Error::new(Errno::ENOENT));
        }
        if self.0.len() >= 4096 || self.0.split('/').any(|s| s.len() > 255) {
            return Err(Error::new(Errno::ENAMETOOLONG));
        }
        Ok(())
    }
    fn walk(&self, mut node: Arc<dyn Inode>, path: &str) -> Result<Arc<dyn Inode>> {
        for name in path.split('/').filter(|s| !s.is_empty()) {
            if node.typ() != InodeType::Directory {
                return Err(Error::new(Errno::ENOTDIR));
            }
            self.1.check(node.as_ref(), 1)?;
            if name != "." {
                node = node.lookup(name)?;
            }
        }
        Ok(node)
    }
    pub fn lookup(&self, start: Arc<dyn Inode>) -> Result<Arc<dyn Inode>> {
        self.validate()?;
        let node = self.walk(start, &self.0)?;
        if self.0.ends_with('/') && node.typ() != InodeType::Directory {
            return Err(Error::new(Errno::ENOTDIR));
        }
        Ok(node)
    }
    pub fn parent(&self, start: Arc<dyn Inode>) -> Result<(Arc<dyn Inode>, &str)> {
        self.validate()?;
        let path = self.0.trim_end_matches('/');
        let (prefix, name) = path.rsplit_once('/').unwrap_or(("", path));
        if name.is_empty() {
            return Err(Error::new(Errno::EBUSY));
        }
        let parent = self.walk(start, prefix)?;
        if parent.typ() != InodeType::Directory {
            return Err(Error::new(Errno::ENOTDIR));
        }
        self.1.check(parent.as_ref(), 1)?;
        Ok((parent, name))
    }
    pub fn create(&self, start: Arc<dyn Inode>, typ: InodeType) -> Result<Arc<dyn Inode>> {
        if self.0.ends_with('/') && typ != InodeType::Directory {
            return Err(Error::new(Errno::EISDIR));
        }
        let (parent, name) = self.parent(start)?;
        parent.create(name, typ)
    }
}
