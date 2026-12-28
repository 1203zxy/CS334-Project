//! Writable Ext4 mount. The core owns the block cache and journal. A single
//! sleepable lock serializes disk operations, inode identity and orphan reaping.
use super::{
    Inode, InodeMeta, InodeType,
    access::{Credentials, Permissions},
    locks::Locks,
};
use crate::{
    drivers::blk::BlockDevice,
    error::{Errno, Error, Result},
};
use alloc::{
    collections::{BTreeMap, BTreeSet},
    string::String,
    sync::{Arc, Weak},
    vec,
    vec::Vec,
};
use ostd::{
    mm::{FallibleVmRead, FallibleVmWrite, VmReader, VmWriter},
    sync::Mutex,
};
use rsext4::{
    Clock, DirectoryCursor, DirectoryEntryType, Ext4, Ext4Error, Ext4ErrorKind, Ext4Result,
    Ext4Timestamp, FileName, FilePermissions, InodeInfo, InodeMetadataUpdate, InodeNumber,
    MountOptions, MountServices, MountedServices, MutationContext, NoopObserver, RenameOptions,
    UnlinkOutcome,
};

struct Rtc;
impl Clock for Rtc {
    fn now(&self) -> Ext4Result<Ext4Timestamp> {
        let now = crate::drivers::rtc::realtime().map_err(|_| Ext4Error::io())?;
        Ok(Ext4Timestamp::new(now.as_secs() as i64, now.subsec_nanos()))
    }
}
impl From<Ext4Error> for Error {
    fn from(err: Ext4Error) -> Self {
        use Ext4ErrorKind::*;
        Self::new(match err.kind() {
            NotFound => Errno::ENOENT,
            AlreadyExists => Errno::EEXIST,
            NotDirectory => Errno::ENOTDIR,
            IsDirectory => Errno::EISDIR,
            NotEmpty => Errno::ENOTEMPTY,
            InvalidInput => Errno::EINVAL,
            ReadOnly => Errno::EROFS,
            NoSpace | QuotaExceeded => Errno::ENOSPC,
            NoMemory => Errno::ENOMEM,
            PermissionDenied => Errno::EACCES,
            Busy => Errno::EBUSY,
            TooManyLinks => Errno::EMLINK,
            FileTooLarge | Overflow => Errno::EFBIG,
            Unsupported | UnsupportedFeature | UnsupportedCapability => Errno::ENOSYS,
            _ => Errno::EIO,
        })
    }
}
type Volume = Ext4<BlockDevice, MountedServices<(), NoopObserver>>;
pub struct Mount(Mutex<State>);
struct State {
    volume: Volume,
    parent: Weak<dyn Inode>,
    nodes: BTreeMap<u32, Weak<Node>>,
    orphans: BTreeSet<u32>,
}
struct Node {
    mount: Arc<Mount>,
    number: InodeNumber,
    kind: InodeType,
    locks: Locks,
}

fn kind(ty: DirectoryEntryType) -> Result<InodeType> {
    match ty {
        DirectoryEntryType::Directory => Ok(InodeType::Directory),
        DirectoryEntryType::RegularFile => Ok(InodeType::File),
        DirectoryEntryType::Symlink => Ok(InodeType::SymbolLink),
        _ => Err(Error::new(Errno::ENOSYS)),
    }
}
fn name(s: &str) -> Result<FileName<'_>> {
    if matches!(s, "." | "..") {
        return Err(Error::new(Errno::EINVAL));
    }
    Ok(FileName::new(s.as_bytes())?)
}

impl State {
    fn node(&mut self, mount: &Arc<Mount>, info: InodeInfo) -> Result<Arc<dyn Inode>> {
        let key = info.number.raw();
        if let Some(node) = self.nodes.get(&key).and_then(Weak::upgrade) {
            return Ok(node);
        }
        let node = Arc::new(Node {
            mount: mount.clone(),
            number: info.number,
            kind: kind(info.file_type())?,
            locks: Locks::new(),
        });
        self.nodes.insert(key, Arc::downgrade(&node));
        Ok(node)
    }
    fn orphan(&mut self, out: UnlinkOutcome) -> Result<()> {
        if out.requires_reap() {
            self.orphans.insert(out.inode.raw());
        }
        self.reap()
    }
    // Closing an FD may occur while process locks are held. Defer disk I/O
    // until the next mutation or sync, never run the journal from Drop.
    fn reap(&mut self) -> Result<()> {
        let Self {
            volume,
            nodes,
            orphans,
            ..
        } = self;
        let mut result = Ok(());
        orphans.retain(|&key| {
            if nodes.get(&key).is_some_and(|w| w.strong_count() != 0) {
                return true;
            }
            if let Err(err) = InodeNumber::new(key).and_then(|ino| volume.reap_unlinked_inode(ino))
            {
                result = Err(err.into());
                return true;
            }
            nodes.remove(&key);
            false
        });
        result
    }
}
impl Mount {
    pub fn open(device: BlockDevice, parent: &Arc<dyn Inode>) -> Result<Arc<Self>> {
        let clock = Rtc;
        let volume = Ext4::mount(
            device,
            MountServices::new(clock, (), NoopObserver),
            MountOptions::read_write(),
        )?;
        Ok(Arc::new(Self(Mutex::new(State {
            volume,
            parent: Arc::downgrade(parent),
            nodes: BTreeMap::new(),
            orphans: BTreeSet::new(),
        }))))
    }
    pub fn root(self: &Arc<Self>) -> Result<Arc<dyn Inode>> {
        let mut state = self.0.lock();
        let root = state.volume.root_inode();
        let info = state.volume.inode(root)?;
        state.node(self, info)
    }
    pub fn unmount(&self) -> Result<()> {
        let mut state = self.0.lock();
        state.reap()?;
        if !state.orphans.is_empty() {
            return Err(Error::new(Errno::EBUSY));
        }
        state.volume.sync()?;
        state.volume.unmount()?;
        Ok(())
    }
}
impl Node {
    fn info(&self) -> Result<InodeInfo> {
        Ok(self.mount.0.lock().volume.inode(self.number)?)
    }
    fn write(&self, offset: Option<usize>, mut reader: VmReader) -> Result<(usize, usize)> {
        if self.kind != InodeType::File {
            return Err(Error::new(Errno::EISDIR));
        }
        let mut buf = vec![0u8; reader.remain().min(65536)];
        let mut state = self.mount.0.lock();
        let start = match offset {
            Some(n) => n,
            None => state.volume.inode(self.number)?.size as usize,
        };
        start
            .checked_add(reader.remain())
            .filter(|&end| end <= isize::MAX as usize)
            .ok_or(Error::new(Errno::EFBIG))?;
        let mut n = 0;
        while reader.remain() > 0 {
            let len = reader.remain().min(buf.len());
            let copied = reader
                .read_fallible(&mut VmWriter::from(&mut buf[..len]))
                .unwrap_or_else(|(_, k)| k);
            if copied == 0 {
                if n == 0 {
                    return Err(Error::new(Errno::EFAULT));
                }
                break;
            }
            if let Err(e) =
                state
                    .volume
                    .write_inode(self.number, (start + n) as u64, &buf[..copied])
            {
                if n == 0 {
                    return Err(e.into());
                }
                break;
            }
            n += copied;
            if copied < len {
                break;
            }
        }
        Ok((n, start + n))
    }
}
impl Inode for Node {
    fn device_id(&self) -> u64 {
        3
    }
    fn ino(&self) -> u64 {
        self.number.raw() as u64
    }
    fn typ(&self) -> InodeType {
        self.kind
    }
    fn read_only(&self) -> bool {
        false
    }
    fn locks(&self) -> Option<&Locks> {
        Some(&self.locks)
    }
    fn metadata(&self) -> Result<InodeMeta> {
        let i = self.info()?;
        Ok(InodeMeta {
            size: i.size as usize,
            links: i.links as u32,
            sectors: i.blocks,
            atime: core::time::Duration::from_secs(i.atime as u64),
            mtime: core::time::Duration::from_secs(i.mtime as u64),
            ctime: core::time::Duration::from_secs(i.ctime as u64),
        })
    }
    fn permissions(&self) -> Result<Permissions> {
        let i = self.info()?;
        Ok(Permissions {
            owner: Credentials {
                uid: i.uid,
                gid: i.gid,
            },
            mode: i.mode as u32 & 0o777,
        })
    }
    fn chmod(&self, mode: u32) -> Result<()> {
        self.mount.0.lock().volume.update_inode_metadata(
            self.number,
            InodeMetadataUpdate {
                permissions: Some(FilePermissions::new((mode & 0o777) as u16)?),
                ..Default::default()
            },
        )?;
        Ok(())
    }
    fn lookup(&self, s: &str) -> Result<Arc<dyn Inode>> {
        let mut state = self.mount.0.lock();
        if s == ".." && self.number == state.volume.root_inode() {
            return state.parent.upgrade().ok_or(Error::new(Errno::ENOENT));
        }
        let info = state
            .volume
            .lookup_child(self.number, FileName::new(s.as_bytes())?)?
            .ok_or(Error::new(Errno::ENOENT))?;
        state.node(&self.mount, info)
    }
    fn entries(&self) -> Result<Vec<(String, InodeType)>> {
        let mut state = self.mount.0.lock();
        let mut cursor = DirectoryCursor::Start;
        let mut entries = Vec::new();
        loop {
            let batch = state.volume.read_directory(self.number, cursor, 64)?;
            if batch.is_empty() {
                break;
            }
            for item in batch {
                if item.next_cursor == cursor {
                    return Err(Error::new(Errno::EIO));
                }
                cursor = item.next_cursor;
                if item.name == b"." || item.name == b".." {
                    continue;
                }
                entries.push((
                    String::from_utf8(item.name).map_err(|_| Error::new(Errno::EINVAL))?,
                    kind(item.file_type)?,
                ));
            }
        }
        Ok(entries)
    }
    fn create(&self, s: &str, t: InodeType) -> Result<Arc<dyn Inode>> {
        self.create_with(
            s,
            t,
            Permissions {
                owner: Credentials::default(),
                mode: if t == InodeType::Directory {
                    0o755
                } else {
                    0o644
                },
            },
        )
    }
    fn create_with(&self, s: &str, t: InodeType, perm: Permissions) -> Result<Arc<dyn Inode>> {
        let ctx = MutationContext::new(perm.owner.uid, perm.owner.gid, 0, 0);
        let bits = FilePermissions::new(perm.mode as u16)?;
        let mut state = self.mount.0.lock();
        state.reap()?;
        let info = match t {
            InodeType::Directory => {
                state
                    .volume
                    .create_directory(ctx, self.number, name(s)?, bits)?
            }
            InodeType::File => {
                state
                    .volume
                    .create_regular_file(ctx, self.number, name(s)?, bits)?
            }
            _ => return Err(Error::new(Errno::ENOSYS)),
        };
        state.node(&self.mount, info)
    }
    fn unlink(&self, s: &str, directory: bool) -> Result<()> {
        let mut state = self.mount.0.lock();
        let out = if directory {
            state.volume.remove_empty_directory(self.number, name(s)?)?
        } else {
            state.volume.unlink(self.number, name(s)?)?
        };
        state.orphan(out)
    }
    fn rename(&self, old: &str, dest: Arc<dyn Inode>, new: &str) -> Result<()> {
        let dst = (&*dest as &dyn core::any::Any)
            .downcast_ref::<Self>()
            .filter(|d| Arc::ptr_eq(&self.mount, &d.mount))
            .ok_or(Error::new(Errno::EXDEV))?;
        let mut state = self.mount.0.lock();
        let out = state.volume.rename(
            self.number,
            name(old)?,
            dst.number,
            name(new)?,
            RenameOptions::REPLACE,
        )?;
        if let Some(removed) = out.replaced {
            state.orphan(removed)?
        }
        Ok(())
    }
    fn truncate(&self, len: usize) -> Result<()> {
        self.mount
            .0
            .lock()
            .volume
            .truncate_inode(self.number, len as u64)?;
        Ok(())
    }
    fn sync(&self, _data_only: bool) -> Result<()> {
        let mut state = self.mount.0.lock();
        state.reap()?;
        state.volume.sync()?;
        Ok(())
    }
    fn write_at(&self, offset: usize, reader: VmReader) -> Result<usize> {
        Ok(self.write(Some(offset), reader)?.0)
    }
    fn append(&self, reader: VmReader) -> Result<(usize, usize)> {
        self.write(None, reader)
    }
    fn read_at(&self, offset: usize, mut writer: VmWriter) -> Result<usize> {
        if self.kind != InodeType::File {
            return Err(Error::new(Errno::EISDIR));
        }
        let mut buf = vec![0u8; writer.avail().min(65536)];
        let mut state = self.mount.0.lock();
        let mut n = 0;
        while writer.avail() > 0 {
            let len = writer.avail().min(buf.len());
            let k = state
                .volume
                .read_inode(self.number, (offset + n) as u64, &mut buf[..len])?;
            if k == 0 {
                break;
            }
            let copied = writer
                .write_fallible(&mut VmReader::from(&buf[..k]))
                .unwrap_or_else(|(_, k)| k);
            n += copied;
            if copied < k {
                if n == 0 {
                    return Err(Error::new(Errno::EFAULT));
                }
                break;
            }
        }
        Ok(n)
    }
    fn read_link(&self) -> Result<String> {
        if self.kind != InodeType::SymbolLink {
            return Err(Error::new(Errno::EINVAL));
        }
        let mut state = self.mount.0.lock();
        let size = state.volume.inode(self.number)?.size as usize;
        if size >= 4096 {
            return Err(Error::new(Errno::ENAMETOOLONG));
        }
        let mut bytes = vec![0; size];
        if state.volume.read_inode(self.number, 0, &mut bytes)? != size {
            return Err(Error::new(Errno::EIO));
        }
        String::from_utf8(bytes).map_err(|_| Error::new(Errno::EIO))
    }
    fn write_link(&self, _: &str) -> Result<()> {
        Err(Error::new(Errno::ENOSYS))
    }
}
