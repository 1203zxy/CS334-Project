use super::{FileLike, Stderr, Stdin, Stdout};
use crate::error::{Errno, Error, Result};
use alloc::{sync::Arc, vec::Vec};

pub type FileDescriptor = i32;
pub const MAX_FDS: usize = 1024;

// Descriptor flags are private to each slot. The open file and its offset are shared.
#[derive(Clone)]
pub struct FileEntry {
    file: Arc<dyn FileLike>,
    pub cloexec: bool,
}
impl FileEntry {
    pub fn new(file: Arc<dyn FileLike>) -> Self {
        Self {
            file,
            cloexec: false,
        }
    }
    pub fn release_locks(&self, pid: usize) {
        if let Some(node) = self.file.as_inode() {
            if let Some(locks) = node.locks() {
                locks.release(pid)
            }
        }
    }
    pub fn file(&self) -> &Arc<dyn FileLike> {
        &self.file
    }
    pub fn clone_entry(&self) -> Self {
        self.clone()
    }
    pub fn readable(&self) -> bool {
        self.file.access_flags() & 3 != 1
    }
    pub fn writable(&self) -> bool {
        self.file.access_flags() & 3 != 0
    }
}
#[derive(Clone, Default)]
pub struct FileTable {
    table: Vec<Option<FileEntry>>,
    fds_in_use: usize,
}
impl FileTable {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn clear(&mut self) {
        self.table.clear();
        self.fds_in_use = 0
    }
    pub fn len(&self) -> usize {
        self.fds_in_use
    }
    pub fn duplicate(&self) -> Self {
        self.clone()
    }
    pub fn new_with_standard_io() -> Self {
        Self {
            table: alloc::vec![
                Some(FileEntry::new(Arc::new(Stdin))),
                Some(FileEntry::new(Arc::new(Stdout))),
                Some(FileEntry::new(Arc::new(Stderr)))
            ],
            fds_in_use: 3,
        }
    }
    fn install(&mut self, fd: usize, entry: FileEntry) -> Result<FileDescriptor> {
        if fd >= MAX_FDS {
            return Err(Error::new(Errno::EBADF));
        }
        if fd >= self.table.len() {
            self.table.resize_with(fd + 1, || None)
        }
        if self.table[fd].replace(entry).is_none() {
            self.fds_in_use += 1
        }
        Ok(fd as i32)
    }
    fn allocate(&mut self, min: usize, entry: FileEntry) -> Result<FileDescriptor> {
        let fd = (min..MAX_FDS)
            .find(|&i| self.get(i as i32).is_none())
            .ok_or(Error::new(Errno::EMFILE))?;
        self.install(fd, entry)
    }
    pub fn insert(&mut self, entry: FileEntry) -> Result<FileDescriptor> {
        self.allocate(0, entry)
    }
    pub fn get(&self, fd: i32) -> Option<&FileEntry> {
        self.table.get(fd as usize)?.as_ref()
    }
    pub fn set_cloexec(&mut self, fd: i32, value: bool) -> Result<()> {
        self.table
            .get_mut(fd as usize)
            .and_then(Option::as_mut)
            .ok_or(Error::new(Errno::EBADF))?
            .cloexec = value;
        Ok(())
    }
    fn copy_entry(&self, fd: i32, cloexec: bool) -> Result<FileEntry> {
        let file = self.get(fd).ok_or(Error::new(Errno::EBADF))?.file.clone();
        Ok(FileEntry { file, cloexec })
    }
    pub fn dup(&mut self, fd: i32, min: i32, cloexec: bool) -> Result<i32> {
        if min as usize >= MAX_FDS {
            return Err(Error::new(Errno::EINVAL));
        }
        self.allocate(min as usize, self.copy_entry(fd, cloexec)?)
    }
    pub fn dup3(&mut self, fd: i32, new: i32, cloexec: bool) -> Result<i32> {
        if fd == new {
            return Err(Error::new(Errno::EINVAL));
        }
        self.install(new as usize, self.copy_entry(fd, cloexec)?)
    }
    pub fn close(&mut self, fd: i32) -> Option<FileEntry> {
        let entry = self.table.get_mut(fd as usize)?.take()?;
        self.fds_in_use -= 1;
        Some(entry)
    }
    pub fn release_locks(&self, pid: usize, exec_only: bool) {
        for entry in self.table.iter().flatten() {
            if exec_only && !entry.cloexec {
                continue;
            }
            entry.release_locks(pid);
        }
    }
    pub fn close_on_exec(&mut self) {
        for entry in &mut self.table {
            if entry.as_ref().is_some_and(|e| e.cloexec) {
                *entry = None;
                self.fds_in_use -= 1;
            }
        }
    }
}
