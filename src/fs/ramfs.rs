use super::access::{Credentials, Permissions};
use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
static NEXT_INO: AtomicU64 = AtomicU64::new(1);
use super::{FileSystem, Inode, InodeMeta, InodeType};
use crate::error::{Errno, Error, Result};
use alloc::{
    collections::BTreeMap,
    string::{String, ToString},
    sync::{Arc, Weak},
    vec::Vec,
};
use ostd::{
    mm::{FallibleVmRead, FallibleVmWrite, VmReader, VmWriter},
    sync::Mutex,
};

// Serialize directory changes per mount, including cross-directory moves.
// File I/O only locks the individual file.
pub struct RamInode {
    namespace: Arc<Mutex<()>>,
    this: Weak<Self>,
    parent: Mutex<Weak<Self>>,
    inner: Inner,
    perm: Mutex<Permissions>,
    ino: u64,
    mounted: spin::Once<Arc<dyn Inode>>,
    locks: super::locks::Locks,
}
type Children = BTreeMap<String, Arc<RamInode>>;
enum Inner {
    Null,
    File(Mutex<Vec<u8>>),
    Directory(Mutex<Children>),
}

fn validate(name: &str) -> Result<()> {
    if name.len() > 255 {
        return Err(Error::new(Errno::ENAMETOOLONG));
    }
    if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
        return Err(Error::new(Errno::EINVAL));
    }
    Ok(())
}

fn resize(buf: &mut Vec<u8>, len: usize) -> Result<()> {
    if len > isize::MAX as usize {
        return Err(Error::new(Errno::EFBIG));
    }
    buf.try_reserve(len.saturating_sub(buf.len()))
        .map_err(|_| Error::new(Errno::ENOSPC))?;
    buf.resize(len, 0);
    Ok(())
}

impl RamInode {
    fn new(
        namespace: Arc<Mutex<()>>,
        parent: Option<Weak<Self>>,
        inner: Inner,
        perm: Permissions,
    ) -> Arc<Self> {
        Arc::new_cyclic(|this| Self {
            namespace,
            this: this.clone(),
            parent: Mutex::new(parent.unwrap_or_else(|| this.clone())),
            inner,
            perm: Mutex::new(perm),
            locks: super::locks::Locks::new(),
            mounted: spin::Once::new(),
            ino: NEXT_INO.fetch_add(1, Relaxed),
        })
    }
    fn dir(&self) -> Result<&Mutex<Children>> {
        match &self.inner {
            Inner::Directory(d) => Ok(d),
            _ => Err(Error::new(Errno::ENOTDIR)),
        }
    }
    // Called under the namespace lock. Open handles can outlive rmdir.
    fn linked_dir(&self) -> Result<&Mutex<Children>> {
        let children = self.dir()?;
        if self.parent.lock().upgrade().is_none() {
            return Err(Error::new(Errno::ENOENT));
        }
        Ok(children)
    }
    fn data(&self) -> Result<&Mutex<Vec<u8>>> {
        match &self.inner {
            Inner::File(f) => Ok(f),
            _ => Err(Error::new(Errno::EISDIR)),
        }
    }
    fn write(&self, offset: Option<usize>, mut reader: VmReader) -> Result<(usize, usize)> {
        if matches!(self.inner, Inner::Null) {
            return Ok((reader.remain(), 0));
        }
        let mut data = self.data()?.lock();
        let old = data.len();
        let start = offset.unwrap_or(old);
        if reader.remain() == 0 {
            return Ok((0, start));
        }
        let end = start
            .checked_add(reader.remain())
            .ok_or(Error::new(Errno::EFBIG))?;
        if end > old {
            resize(&mut data, end)?
        }
        let n = reader
            .read_fallible(&mut VmWriter::from(&mut data[start..end]))
            .unwrap_or_else(|(_, n)| n);
        if n == 0 {
            data.truncate(old);
            return Err(Error::new(Errno::EFAULT));
        }
        data.truncate(old.max(start + n));
        Ok((n, start + n))
    }
    fn check_remove(&self, directory: bool) -> Result<()> {
        if self.mounted.get().is_some() {
            return Err(Error::new(Errno::EBUSY));
        }
        match (&self.inner, directory) {
            (Inner::Directory(_), false) => Err(Error::new(Errno::EISDIR)),
            (Inner::File(_) | Inner::Null, true) => Err(Error::new(Errno::ENOTDIR)),
            (Inner::Directory(d), true) if !d.lock().is_empty() => {
                Err(Error::new(Errno::ENOTEMPTY))
            }
            _ => Ok(()),
        }
    }
}

impl Inode for RamInode {
    fn read_at(&self, offset: usize, mut writer: VmWriter) -> Result<usize> {
        if matches!(self.inner, Inner::Null) {
            return Ok(0);
        }
        let data = self.data()?.lock();
        if offset >= data.len() || writer.avail() == 0 {
            return Ok(0);
        }
        let n = writer.avail().min(data.len() - offset);
        writer
            .write_fallible(&mut VmReader::from(&data[offset..offset + n]))
            .or_else(|(_, n)| {
                if n > 0 {
                    Ok(n)
                } else {
                    Err(Error::new(Errno::EFAULT))
                }
            })
    }
    fn write_at(&self, offset: usize, reader: VmReader) -> Result<usize> {
        Ok(self.write(Some(offset), reader)?.0)
    }
    fn append(&self, reader: VmReader) -> Result<(usize, usize)> {
        self.write(None, reader)
    }
    fn truncate(&self, len: usize) -> Result<()> {
        if matches!(self.inner, Inner::Null) {
            return Ok(());
        }
        resize(&mut self.data()?.lock(), len)
    }
    fn metadata(&self) -> Result<InodeMeta> {
        let size = match &self.inner {
            Inner::File(f) => f.lock().len(),
            Inner::Directory(_) | Inner::Null => 0,
        };
        Ok(InodeMeta {
            size,
            links: if self.parent.lock().upgrade().is_some() {
                1
            } else {
                0
            },
            sectors: (size as u64).div_ceil(512),
            ..Default::default()
        })
    }
    fn lookup(&self, name: &str) -> Result<Arc<dyn Inode>> {
        let _guard = self.namespace.lock();
        let dir = self.dir()?;
        let found = match name {
            "." => self.this.upgrade(),
            ".." => self.parent.lock().upgrade(),
            _ => {
                validate(name)?;
                dir.lock().get(name).cloned()
            }
        };
        let child = found.ok_or(Error::new(Errno::ENOENT))?;
        if let Some(mount) = child.mounted.get() {
            return Ok(mount.clone());
        }
        Ok(child)
    }
    fn entries(&self) -> Result<Vec<(String, InodeType)>> {
        let _guard = self.namespace.lock();
        Ok(self
            .dir()?
            .lock()
            .iter()
            .map(|(name, node)| (name.clone(), node.typ()))
            .collect())
    }
    fn permissions(&self) -> Result<Permissions> {
        Ok(*self.perm.lock())
    }
    fn chmod(&self, mode: u32) -> Result<()> {
        self.perm.lock().mode = mode & 0o777;
        Ok(())
    }
    fn locks(&self) -> Option<&super::locks::Locks> {
        Some(&self.locks)
    }
    fn read_only(&self) -> bool {
        false
    }
    fn ino(&self) -> u64 {
        self.ino
    }
    // RamFS has no deferred device writes.
    fn sync(&self, _data_only: bool) -> Result<()> {
        Ok(())
    }
    fn create(&self, name: &str, typ: InodeType) -> Result<Arc<dyn Inode>> {
        self.create_with(
            name,
            typ,
            Permissions {
                owner: Credentials::default(),
                mode: if typ == InodeType::Directory {
                    0o755
                } else {
                    0o644
                },
            },
        )
    }
    fn create_with(&self, name: &str, typ: InodeType, perm: Permissions) -> Result<Arc<dyn Inode>> {
        validate(name)?;
        let _guard = self.namespace.lock();
        let mut dir = self.linked_dir()?.lock();
        if dir.contains_key(name) {
            return Err(Error::new(Errno::EEXIST));
        }
        let inner = match typ {
            InodeType::File => Inner::File(Mutex::new(Vec::new())),
            InodeType::Directory => Inner::Directory(Mutex::new(BTreeMap::new())),
            _ => return Err(Error::new(Errno::ENOSYS)),
        };
        let node = Self::new(self.namespace.clone(), Some(self.this.clone()), inner, perm);
        dir.insert(name.to_string(), node.clone());
        Ok(node)
    }
    fn unlink(&self, name: &str, directory: bool) -> Result<()> {
        validate(name)?;
        let _guard = self.namespace.lock();
        let mut dir = self.linked_dir()?.lock();
        dir.get(name)
            .ok_or(Error::new(Errno::ENOENT))?
            .check_remove(directory)?;
        if let Some(removed) = dir.remove(name) {
            *removed.parent.lock() = Weak::new();
        }
        Ok(())
    }
    fn rename(&self, name: &str, dest: Arc<dyn Inode>, new: &str) -> Result<()> {
        validate(name)?;
        validate(new)?;
        let dest = (&*dest as &dyn core::any::Any)
            .downcast_ref::<Self>()
            .ok_or(Error::new(Errno::EXDEV))?;
        if !Arc::ptr_eq(&self.namespace, &dest.namespace) {
            return Err(Error::new(Errno::EXDEV));
        }
        let _guard = self.namespace.lock();
        let src = self.dir()?;
        let dst = dest.linked_dir()?;
        let node = src
            .lock()
            .get(name)
            .cloned()
            .ok_or(Error::new(Errno::ENOENT))?;
        if node.mounted.get().is_some() {
            return Err(Error::new(Errno::EBUSY));
        }
        if core::ptr::eq(self, dest) && name == new {
            return Ok(());
        }
        if node.typ() == InodeType::Directory {
            let mut cursor = dest.this.upgrade();
            while let Some(dir) = cursor {
                if Arc::ptr_eq(&node, &dir) {
                    return Err(Error::new(Errno::EINVAL));
                }
                let parent = dir.parent.lock().clone();
                if parent.ptr_eq(&dir.this) {
                    break;
                }
                cursor = parent.upgrade();
            }
        }
        if let Some(old) = dst.lock().get(new) {
            old.check_remove(node.typ() == InodeType::Directory)?
        }
        src.lock().remove(name);
        *node.parent.lock() = dest.this.clone();
        if let Some(replaced) = dst.lock().insert(new.to_string(), node) {
            *replaced.parent.lock() = Weak::new();
        }
        Ok(())
    }
    fn read_link(&self) -> Result<String> {
        Err(Error::new(Errno::EINVAL))
    }
    fn write_link(&self, _: &str) -> Result<()> {
        Err(Error::new(Errno::EINVAL))
    }
    fn typ(&self) -> InodeType {
        match &self.inner {
            Inner::Directory(_) => InodeType::Directory,
            Inner::File(_) | Inner::Null => InodeType::File,
        }
    }
}
pub struct RamFS {
    root: Arc<RamInode>,
}
impl RamFS {
    pub fn install_null(&self) -> Result<()> {
        let dev = self.root.create("dev", InodeType::Directory)?;
        let parent = (&*dev as &dyn core::any::Any)
            .downcast_ref::<RamInode>()
            .ok_or(Error::new(Errno::EINVAL))?;
        let null = RamInode::new(
            parent.namespace.clone(),
            Some(parent.this.clone()),
            Inner::Null,
            Permissions {
                owner: Credentials::default(),
                mode: 0o666,
            },
        );
        parent.dir()?.lock().insert("null".to_string(), null);
        Ok(())
    }

    // Called once, before exposing the namespace to any user task.
    pub fn mount(&self, name: &str, root: Arc<dyn Inode>) -> Result<()> {
        let dir = self.root.create(name, InodeType::Directory)?;
        let point = (&*dir as &dyn core::any::Any)
            .downcast_ref::<RamInode>()
            .ok_or(Error::new(Errno::EINVAL))?;
        point.mounted.call_once(|| root);
        Ok(())
    }
    pub fn new() -> Self {
        Self {
            root: RamInode::new(
                Arc::new(Mutex::new(())),
                None,
                Inner::Directory(Mutex::new(BTreeMap::new())),
                Permissions {
                    owner: Credentials::default(),
                    mode: 0o755,
                },
            ),
        }
    }
}
impl FileSystem for RamFS {
    fn name(&self) -> &str {
        "ramfs"
    }
    fn root_inode(&self) -> Arc<dyn Inode> {
        self.root.clone()
    }
}
