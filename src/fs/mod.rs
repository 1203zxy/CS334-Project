#![expect(unused)]

pub mod ext2;
mod file;
pub mod file_table;
pub mod pipe;
pub mod ramfs;
pub mod util;

use crate::error::{Errno, Error, Result};
use core::{ffi::CStr, time::Duration};

use alloc::{
    boxed::Box,
    string::{String, ToString},
    sync::Arc,
    vec::Vec,
};
pub use file::{FileLike, Stderr, Stdin, Stdout, POLLERR, POLLHUP, POLLIN, POLLNVAL, POLLOUT};
use ostd::{
    early_println,
    mm::{VmReader, VmWriter},
};
use spin::Once;

pub static ROOT: Once<Box<dyn FileSystem>> = Once::new();

pub static EXT2_FS: Once<Arc<dyn FileSystem>> = Once::new();

const LD_SO: &[u8] = include_bytes!("../../resources/agent/gnu/ld-linux-riscv64-lp64d.so.1");
const LIBC_SO: &[u8] = include_bytes!("../../resources/agent/gnu/libc.so.6");
const LIBM_SO: &[u8] = include_bytes!("../../resources/agent/gnu/libm.so.6");
const LIBGCC_SO: &[u8] = include_bytes!("../../resources/agent/gnu/libgcc_s.so.1");

pub fn init() {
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

    // Build the standard root filesystem once. This is idempotent.
    let root = root_inode();
    for dir in [
        "bin", "dev", "etc", "lib", "lib/riscv64-linux-gnu", "opt", "opt/final",
        "opt/final/bin", "opt/final/scenarios", "proc", "tmp", "usr", "usr/lib",
        "disk",
    ] {
        let _ = mkdir_in(root.clone(), dir);
    }
    if let Ok(tmp) = lookup_abs("/tmp") {
        let _ = tmp.chmod(0o1777);
    }

    // Dynamic loader and glibc runtime libraries for the pi-rs agent.
    for (dir, name, data) in [
        ("/lib", "ld-linux-riscv64-lp64d.so.1", LD_SO),
        ("/lib", "libc.so.6", LIBC_SO),
        ("/lib", "libm.so.6", LIBM_SO),
        ("/lib", "libgcc_s.so.1", LIBGCC_SO),
        ("/lib/riscv64-linux-gnu", "ld-linux-riscv64-lp64d.so.1", LD_SO),
        ("/lib/riscv64-linux-gnu", "libc.so.6", LIBC_SO),
        ("/lib/riscv64-linux-gnu", "libm.so.6", LIBM_SO),
        ("/lib/riscv64-linux-gnu", "libgcc_s.so.1", LIBGCC_SO),
    ] {
        let full = alloc::format!("{}/{}", dir, name);
        if lookup_abs(&full).is_err() {
            let _ = write_abs(&full, data, 0o755);
        }
    }

    let _ = write_abs(
        "/etc/passwd",
        b"root:x:0:0:root:/root:/bin/sh\nuser:x:1000:1000:user:/disk:/bin/sh\n",
        0o644,
    );
    let _ = write_abs(
        "/etc/group",
        b"root:x:0:root\nuser:x:1000:user\n",
        0o644,
    );
    let _ = write_abs("/etc/hostname", b"lab14\n", 0o644);
    let _ = write_abs("/etc/resolv.conf", b"nameserver 192.0.2.1\n", 0o644);
}

pub fn root_inode() -> Arc<dyn Inode> {
    ROOT.get().expect("fs::init not called").root_inode()
}

pub fn tokens(path: &str, cwd: &str) -> Vec<String> {
    let mut parts: Vec<String> = if path.starts_with('/') {
        Vec::new()
    } else {
        cwd.split('/')
            .filter(|s| !s.is_empty() && *s != ".")
            .map(ToString::to_string)
            .collect()
    };
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            name => parts.push(name.to_string()),
        }
    }
    parts
}

fn lookup_parts(start: Arc<dyn Inode>, parts: &[String], depth: usize) -> Result<Arc<dyn Inode>> {
    let mut current = start;
    let mut idx = 0;
    // The course disk image is attached as the second block device. Route
    // `/disk` to its root so the adapter's cwd and SQLite paths resolve.
    if depth == 0 && parts.first().map(String::as_str) == Some("disk") {
        if let Some(ext2) = EXT2_FS.get() {
            current = ext2.root_inode();
            idx = 1;
        }
    }
    while idx < parts.len() {
        let next = current.lookup(&parts[idx])?;
        if next.typ() == InodeType::SymbolLink && depth < 8 {
            let target = next.read_link()?;
            let mut combined = tokens(&target, &parts[..idx].join("/"));
            combined.extend_from_slice(&parts[idx + 1..]);
            return lookup_parts(root_inode(), &combined, depth + 1);
        }
        current = next;
        idx += 1;
    }
    Ok(current)
}

pub fn resolve(path: &str, cwd: &str) -> Result<Arc<dyn Inode>> {
    let parts = tokens(path, cwd);
    if parts.is_empty() {
        return Ok(root_inode());
    }
    lookup_parts(root_inode(), &parts, 0)
}

pub fn resolve_parent(path: &str, cwd: &str) -> Result<(Arc<dyn Inode>, String)> {
    let parts = tokens(path, cwd);
    let Some((name, parents)) = parts.split_last() else {
        return Err(Error::new(Errno::EINVAL));
    };
    let parent = lookup_parts(root_inode(), parents, 0)?;
    if parent.typ() != InodeType::Directory {
        return Err(Error::new(Errno::ENOTDIR));
    }
    Ok((parent, name.clone()))
}

pub fn lookup_abs(path: &str) -> Result<Arc<dyn Inode>> {
    resolve(path, "/")
}

fn mkdir_in(start: Arc<dyn Inode>, path: &str) -> Result<Arc<dyn Inode>> {
    let parts = tokens(path, "/");
    let mut current = start;
    for part in parts {
        match current.lookup(&part) {
            Ok(next) => {
                if next.typ() != InodeType::Directory {
                    return Err(Error::new(Errno::ENOTDIR));
                }
                current = next;
            }
            Err(e) if e.code == Errno::ENOENT => {
                current = current.create(&part, InodeType::Directory)?;
            }
            Err(e) => return Err(e),
        }
    }
    Ok(current)
}

pub fn mkdir(path: &str, cwd: &str, mode: u32) -> Result<Arc<dyn Inode>> {
    let (parent, name) = resolve_parent(path, cwd)?;
    let inode = parent.create(&name, InodeType::Directory)?;
    let _ = inode.chmod(mode);
    Ok(inode)
}

pub fn mkdir_all(path: &str, mode: u32) -> Result<Arc<dyn Inode>> {
    mkdir_in(root_inode(), path).map(|inode| {
        let _ = inode.chmod(mode);
        inode
    })
}

pub fn create_file(path: &str, cwd: &str, mode: u32) -> Result<Arc<dyn Inode>> {
    let (parent, name) = resolve_parent(path, cwd)?;
    match parent.lookup(&name) {
        Ok(existing) => Ok(existing),
        Err(e) if e.code == Errno::ENOENT => {
            let inode = parent.create(&name, InodeType::File)?;
            let _ = inode.chmod(mode);
            Ok(inode)
        }
        Err(e) => Err(e),
    }
}

pub fn read_all(inode: &Arc<dyn Inode>) -> Result<Vec<u8>> {
    let size = inode.size();
    let mut buf = alloc::vec![0u8; size];
    if size > 0 {
        let mut writer = VmWriter::from(buf.as_mut_slice()).to_fallible();
        inode.read_at(0, writer)?;
    }
    Ok(buf)
}

pub fn read_all_path(path: &str, cwd: &str) -> Result<Vec<u8>> {
    let inode = resolve(path, cwd)?;
    read_all(&inode)
}

pub fn write_all(inode: &Arc<dyn Inode>, data: &[u8]) -> Result<()> {
    inode.truncate(0)?;
    let mut reader = VmReader::from(data).to_fallible();
    inode.write_at(0, reader)?;
    Ok(())
}

pub fn write_abs(path: &str, data: &[u8], mode: u32) -> Result<()> {
    let inode = create_file(path, "/", mode)?;
    write_all(&inode, data)
}

pub fn unlink(path: &str, cwd: &str) -> Result<()> {
    let (parent, name) = resolve_parent(path, cwd)?;
    let inode = parent.lookup(&name)?;
    if inode.typ() == InodeType::Directory {
        return Err(Error::new(Errno::EISDIR));
    }
    parent.remove(&name)
}

pub fn rmdir(path: &str, cwd: &str) -> Result<()> {
    let (parent, name) = resolve_parent(path, cwd)?;
    let inode = parent.lookup(&name)?;
    if inode.typ() != InodeType::Directory {
        return Err(Error::new(Errno::ENOTDIR));
    }
    parent.remove(&name)
}

pub fn rename(old: &str, new: &str, cwd: &str) -> Result<()> {
    let (old_parent, old_name) = resolve_parent(old, cwd)?;
    let inode = old_parent.lookup(&old_name)?;
    let (new_parent, new_name) = resolve_parent(new, cwd)?;
    if let Ok(existing) = new_parent.lookup(&new_name) {
        if existing.typ() == InodeType::Directory {
            return Err(Error::new(Errno::EISDIR));
        }
        new_parent.remove(&new_name)?;
    }
    new_parent.create(&new_name, inode.typ())?;
    let target = new_parent.lookup(&new_name)?;
    let data = read_all(&inode)?;
    write_all(&target, &data)?;
    let _ = target.chmod(inode.mode());
    old_parent.remove(&old_name)?;
    Ok(())
}

pub trait FileSystem: Send + Sync {
    fn name(&self) -> &str;

    fn root_inode(&self) -> Arc<dyn Inode>;
}

pub trait Inode: Send + Sync {
    fn lookup(&self, name: &str) -> Result<Arc<dyn Inode>>;
    fn create(&self, name: &str, type_: InodeType) -> Result<Arc<dyn Inode>>;

    fn read_link(&self) -> Result<String>;
    fn write_link(&self, target: &str) -> Result<()>;

    fn read_at(&self, offset: usize, writer: VmWriter) -> Result<usize>;
    fn write_at(&self, offset: usize, reader: VmReader) -> Result<usize>;
    fn metadata(&self) -> &InodeMeta;
    fn size(&self) -> usize;

    fn typ(&self) -> InodeType;

    fn remove(&self, _name: &str) -> Result<()> {
        Err(Error::new(Errno::ENOSYS))
    }

    fn readdir(&self) -> Result<Vec<(String, InodeType)>> {
        Err(Error::new(Errno::ENOTDIR))
    }

    fn truncate(&self, _size: usize) -> Result<()> {
        Err(Error::new(Errno::ENOSYS))
    }

    fn chmod(&self, _mode: u32) -> Result<()> {
        Err(Error::new(Errno::ENOSYS))
    }

    fn chown(&self, _uid: Option<u32>, _gid: Option<u32>) -> Result<()> {
        Err(Error::new(Errno::ENOSYS))
    }

    fn mode(&self) -> u32 {
        match self.typ() {
            InodeType::Directory => 0o755,
            _ => 0o644,
        }
    }

    fn uid(&self) -> u32 {
        0
    }

    fn gid(&self) -> u32 {
        0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InodeType {
    File,
    Directory,
    SymbolLink,
}

pub struct InodeMeta {
    /// File size
    size: usize,
    /// Last access time
    atime: Duration,
    /// Last modification time
    mtime: Duration,
    /// Last status change time
    ctime: Duration,
}
