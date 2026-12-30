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
    // Never hold the position mutex across a blocking destination write.
    // A concurrent read or seek owns its new offset; do not add sent twice.
    fn commit_sendfile(&self, start: usize, end: usize) -> Result<()> {
        let mut pos = self.position.lock();
        if *pos == start {
            *pos = end;
        }
        Ok(())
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

use super::access::{Credentials, Permissions};

const MAX_SYMLINKS: usize = 40;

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
    fn validate(path: &str) -> Result<()> {
        if path.is_empty() {
            return Err(Error::new(Errno::ENOENT));
        }
        if path.len() >= 4096 || path.split('/').any(|s| s.len() > 255) {
            return Err(Error::new(Errno::ENAMETOOLONG));
        }
        Ok(())
    }
    // Only the final component may be created. Keep the unresolved suffix
    // when following a link, including a trailing slash requiring a directory.
    fn walk(
        &self,
        mut node: Arc<dyn Inode>,
        path: &str,
        follow_final: bool,
        create: Option<Permissions>,
    ) -> Result<(Arc<dyn Inode>, bool)> {
        let mut rest = path;
        let mut expanded;
        let mut links = 0;
        while !rest.is_empty() {
            if node.typ() != InodeType::Directory {
                return Err(Error::new(Errno::ENOTDIR));
            }
            rest = rest.trim_start_matches('/');
            if rest.is_empty() {
                break;
            }
            let (name, suffix) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            self.1.check(node.as_ref(), 1)?;
            rest = suffix;
            if name == "." {
                continue;
            }
            let next = match node.lookup(name) {
                Ok(next) => next,
                Err(e) if e.code == Errno::ENOENT && suffix.trim_start_matches('/').is_empty() => {
                    let Some(perm) = create else { return Err(e) };
                    if !suffix.is_empty() {
                        return Err(Error::new(Errno::EISDIR));
                    }
                    self.1.check(node.as_ref(), 3)?;
                    return Ok((node.create_with(name, InodeType::File, perm)?, true));
                }
                Err(e) => return Err(e),
            };
            if next.typ() != InodeType::SymbolLink || (!follow_final && suffix.is_empty()) {
                node = next;
                continue;
            }
            if links == MAX_SYMLINKS {
                return Err(Error::new(Errno::ELOOP));
            }
            links += 1;
            let mut target = next.read_link()?;
            if target.is_empty() {
                return Err(Error::new(Errno::ENOENT));
            }
            // Relative links start at their containing directory, not the cwd.
            if target.starts_with('/') {
                node = super::ROOT
                    .get()
                    .ok_or(Error::new(Errno::ENODEV))?
                    .root_inode();
            }
            target.push_str(suffix);
            Self::validate(&target)?;
            expanded = target;
            rest = &expanded;
        }
        Ok((node, false))
    }
    pub fn lookup(&self, start: Arc<dyn Inode>) -> Result<Arc<dyn Inode>> {
        self.lookup_final(start, true)
    }
    pub fn lookup_final(&self, start: Arc<dyn Inode>, follow: bool) -> Result<Arc<dyn Inode>> {
        self.lookup_or_create(start, follow, None)
            .map(|(node, _)| node)
    }
    pub fn lookup_or_create(
        &self,
        start: Arc<dyn Inode>,
        follow: bool,
        create: Option<Permissions>,
    ) -> Result<(Arc<dyn Inode>, bool)> {
        Self::validate(&self.0)?;
        self.walk(start, &self.0, follow, create)
    }
    pub fn parent(&self, start: Arc<dyn Inode>) -> Result<(Arc<dyn Inode>, &str)> {
        Self::validate(&self.0)?;
        let path = self.0.trim_end_matches('/');
        let (prefix, name) = path.rsplit_once('/').unwrap_or(("", path));
        if name.is_empty() {
            return Err(Error::new(Errno::EBUSY));
        }
        let (parent, _) = self.walk(start, prefix, true, None)?;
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
