use alloc::{
    collections::btree_map::BTreeMap,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
use ostd::{
    mm::{FallibleVmRead, FallibleVmWrite, VmReader, VmWriter},
    sync::{Mutex, RwMutex},
};

use crate::error::{Errno, Error, Result};
use crate::fs::{Inode, InodeMeta, InodeType};

struct RamMeta {
    mode: u32,
    uid: u32,
    gid: u32,
}

pub struct RamInode {
    inner: Inner,
    metadata: InodeMeta,
    meta: Mutex<RamMeta>,
}

enum Inner {
    File(Mutex<Vec<u8>>),
    Directory(RwMutex<BTreeMap<String, Arc<RamInode>>>),
}

impl RamInode {
    pub fn new_file() -> Arc<Self> {
        Self::new_file_with_mode(0o644)
    }

    pub fn new_file_with_mode(mode: u32) -> Arc<Self> {
        Arc::new(RamInode {
            inner: Inner::File(Mutex::new(Vec::new())),
            metadata: InodeMeta {
                size: 0,
                atime: core::time::Duration::new(0, 0),
                mtime: core::time::Duration::new(0, 0),
                ctime: core::time::Duration::new(0, 0),
            },
            meta: Mutex::new(RamMeta { mode, uid: 0, gid: 0 }),
        })
    }

    pub fn new_directory() -> Arc<Self> {
        Self::new_directory_with_mode(0o755)
    }

    pub fn new_directory_with_mode(mode: u32) -> Arc<Self> {
        Arc::new(RamInode {
            inner: Inner::Directory(RwMutex::new(BTreeMap::new())),
            metadata: InodeMeta {
                size: 0,
                atime: core::time::Duration::new(0, 0),
                mtime: core::time::Duration::new(0, 0),
                ctime: core::time::Duration::new(0, 0),
            },
            meta: Mutex::new(RamMeta { mode, uid: 0, gid: 0 }),
        })
    }
}

impl Inode for RamInode {
    fn read_at(&self, offset: usize, mut writer: ostd::mm::VmWriter) -> Result<usize> {
        let Inner::File(data) = &self.inner else {
            return Err(Error::new(Errno::EISDIR));
        };

        let data = data.lock();
        if offset >= data.len() {
            return Ok(0);
        }

        let read_len = core::cmp::min(data.len() - offset, writer.avail());
        writer
            .write_fallible(&mut VmReader::from(
                &(*data.as_slice())[offset..offset + read_len],
            ))
            .unwrap();
        Ok(read_len)
    }

    fn write_at(&self, offset: usize, mut reader: ostd::mm::VmReader) -> Result<usize> {
        let Inner::File(data) = &self.inner else {
            return Err(Error::new(Errno::EISDIR));
        };

        let mut data = data.lock();
        if offset > data.len() {
            data.resize(offset, 0);
        }

        let end = offset + reader.remain();
        if end > data.len() {
            data.resize(end, 0);
        }

        let write_len = core::cmp::min(data.len() - offset, reader.remain());
        reader
            .read_fallible(&mut VmWriter::from(
                &mut (*data.as_mut_slice())[offset..offset + write_len],
            ))
            .unwrap();
        Ok(write_len)
    }

    fn size(&self) -> usize {
        match &self.inner {
            Inner::File(data) => data.lock().len(),
            Inner::Directory(entries) => {
                let n = entries.read().len();
                if n == 0 { 12 } else { (n as usize + 2) * 24 }
            }
        }
    }

    fn metadata(&self) -> &InodeMeta {
        &self.metadata
    }

    fn lookup(&self, name: &str) -> Result<Arc<dyn Inode>> {
        let Inner::Directory(ref entries) = self.inner else {
            return Err(Error::new(Errno::ENOTDIR));
        };
        if name == "." || name.is_empty() {
            return Err(Error::new(Errno::ENOENT));
        }

        let entries = entries.read();
        let inode = entries.get(name).ok_or(Error::new(Errno::ENOENT))?;

        Ok(inode.clone())
    }

    fn create(&self, name: &str, type_: InodeType) -> Result<Arc<dyn Inode>> {
        let Inner::Directory(ref entries) = self.inner else {
            return Err(Error::new(Errno::ENOTDIR));
        };

        if name.is_empty() || name == "." || name == ".." {
            return Err(Error::new(Errno::EINVAL));
        }

        let mut entries = entries.write();
        if entries.contains_key(name) {
            return Err(Error::new(Errno::EEXIST));
        }

        let inode = match type_ {
            InodeType::File => RamInode::new_file(),
            InodeType::Directory => RamInode::new_directory(),
            InodeType::SymbolLink => RamInode::new_file(),
        };

        entries.insert(name.to_string(), inode.clone());

        Ok(inode)
    }

    fn remove(&self, name: &str) -> Result<()> {
        let Inner::Directory(ref entries) = self.inner else {
            return Err(Error::new(Errno::ENOTDIR));
        };
        let mut entries = entries.write();
        match entries.get(name) {
            Some(inode) => {
                if inode.typ() == InodeType::Directory {
                    if let Inner::Directory(children) = &inode.inner {
                        if !children.read().is_empty() {
                            return Err(Error::new(Errno::ENOTEMPTY));
                        }
                    }
                }
            }
            None => return Err(Error::new(Errno::ENOENT)),
        }
        entries.remove(name);
        Ok(())
    }

    fn readdir(&self) -> Result<Vec<(String, InodeType)>> {
        let Inner::Directory(ref entries) = self.inner else {
            return Err(Error::new(Errno::ENOTDIR));
        };
        Ok(entries
            .read()
            .iter()
            .map(|(name, inode)| (name.clone(), inode.typ()))
            .collect())
    }

    fn truncate(&self, size: usize) -> Result<()> {
        let Inner::File(ref data) = self.inner else {
            return Err(Error::new(Errno::EISDIR));
        };
        data.lock().resize(size, 0);
        Ok(())
    }

    fn chmod(&self, mode: u32) -> Result<()> {
        self.meta.lock().mode = mode & 0o7777;
        Ok(())
    }

    fn chown(&self, uid: Option<u32>, gid: Option<u32>) -> Result<()> {
        let mut meta = self.meta.lock();
        if let Some(uid) = uid {
            meta.uid = uid;
        }
        if let Some(gid) = gid {
            meta.gid = gid;
        }
        Ok(())
    }

    fn mode(&self) -> u32 {
        self.meta.lock().mode
    }

    fn uid(&self) -> u32 {
        self.meta.lock().uid
    }

    fn gid(&self) -> u32 {
        self.meta.lock().gid
    }

    fn read_link(&self) -> Result<String> {
        Err(Error::new(Errno::EINVAL))
    }

    fn write_link(&self, _target: &str) -> Result<()> {
        Err(Error::new(Errno::EINVAL))
    }

    fn typ(&self) -> InodeType {
        match &self.inner {
            Inner::Directory(_) => InodeType::Directory,
            Inner::File(_) => InodeType::File,
        }
    }
}

pub struct RamFS {
    root: Arc<RamInode>,
}

impl RamFS {
    pub fn new() -> Self {
        RamFS {
            root: RamInode::new_directory(),
        }
    }
}

impl crate::fs::FileSystem for RamFS {
    fn name(&self) -> &str {
        "ramfs"
    }

    fn root_inode(&self) -> Arc<dyn Inode> {
        self.root.clone()
    }
}
