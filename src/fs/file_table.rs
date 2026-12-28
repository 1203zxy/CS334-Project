use alloc::{sync::Arc, vec::Vec};

use crate::fs::{FileLike, Stderr, Stdin, Stdout};

pub type FileDescriptor = i32;

pub const O_RDONLY: i32 = 0;
pub const O_WRONLY: i32 = 1;
pub const O_RDWR: i32 = 2;
pub const O_ACCMODE: i32 = 3;
pub const O_CREAT: i32 = 0o100;
pub const O_EXCL: i32 = 0o200;
pub const O_TRUNC: i32 = 0o1000;
pub const O_APPEND: i32 = 0o2000;
pub const O_NONBLOCK: i32 = 0o4000;
pub const O_DIRECTORY: i32 = 0o200000;
pub const O_CLOEXEC: i32 = 0o2000000;

/// Represents an open file entry
#[derive(Clone)]
pub struct FileEntry {
    file: Arc<dyn FileLike>,
    flags: i32,
    cloexec: bool,
}

impl FileEntry {
    pub fn new(file: Arc<dyn FileLike>) -> Self {
        FileEntry {
            file,
            flags: O_RDWR,
            cloexec: false,
        }
    }

    pub fn with_flags(file: Arc<dyn FileLike>, flags: i32) -> Self {
        FileEntry {
            file,
            cloexec: flags & O_CLOEXEC != 0,
            flags,
        }
    }

    pub fn file(&self) -> &Arc<dyn FileLike> {
        &self.file
    }

    pub fn clone_entry(&self) -> Self {
        self.clone()
    }

    pub fn flags(&self) -> i32 {
        self.flags
    }

    pub fn set_flags(&mut self, flags: i32) {
        self.flags = flags;
    }

    pub fn is_cloexec(&self) -> bool {
        self.cloexec
    }

    pub fn set_cloexec(&mut self, cloexec: bool) {
        self.cloexec = cloexec;
    }

    pub fn readable(&self) -> bool {
        self.flags & O_ACCMODE != O_WRONLY
    }

    pub fn writable(&self) -> bool {
        self.flags & O_ACCMODE != O_RDONLY
    }
}

/// File table structure
pub struct FileTable {
    table: Vec<Option<FileEntry>>,
    fds_in_use: usize,
}

impl FileTable {
    /// Creates a new file table
    pub fn new() -> Self {
        FileTable {
            table: Vec::new(),
            fds_in_use: 0,
        }
    }

    pub fn clear(&mut self) {
        self.table.clear();
        self.fds_in_use = 0;
    }

    pub fn len(&self) -> usize {
        self.fds_in_use
    }

    pub fn duplicate(&self) -> Self {
        let mut new_table = Vec::new();
        for entry in &self.table {
            if let Some(e) = entry {
                new_table.push(Some(FileEntry {
                    file: e.file.clone(),
                    flags: e.flags,
                    cloexec: e.cloexec,
                }));
            } else {
                new_table.push(None);
            }
        }
        FileTable {
            table: new_table,
            fds_in_use: self.fds_in_use,
        }
    }

    pub fn new_with_standard_io() -> Self {
        let mut table = Vec::new();
        table.push(Some(FileEntry::with_flags(Arc::new(Stdin), O_RDONLY)));
        table.push(Some(FileEntry::with_flags(Arc::new(Stdout), O_WRONLY)));
        table.push(Some(FileEntry::with_flags(Arc::new(Stderr), O_WRONLY)));
        FileTable {
            table,
            fds_in_use: 3,
        }
    }

    pub fn insert(&mut self, entry: FileEntry) -> FileDescriptor {
        if let Some(index) = self.table.iter().position(|e| e.is_none()) {
            self.table[index] = Some(entry);
            self.fds_in_use += 1;
            index as FileDescriptor
        } else {
            self.table.push(Some(entry));
            self.fds_in_use += 1;
            (self.table.len() - 1) as FileDescriptor
        }
    }

    /// Installs `entry` at exactly `fd`, returning any previous entry.
    pub fn install(&mut self, fd: FileDescriptor, entry: FileEntry) -> Option<FileEntry> {
        if fd < 0 {
            return None;
        }
        let idx = fd as usize;
        if idx >= self.table.len() {
            self.table.resize_with(idx + 1, || None);
        }
        let old = self.table[idx].replace(entry);
        if old.is_none() {
            self.fds_in_use += 1;
        }
        old
    }

    /// Returns the lowest unused file descriptor at or above `min`.
    pub fn lowest_free(&self, min: FileDescriptor) -> FileDescriptor {
        let mut fd = min.max(0) as usize;
        while fd < self.table.len() && self.table[fd].is_some() {
            fd += 1;
        }
        fd as FileDescriptor
    }

    pub fn get(&self, fd: FileDescriptor) -> Option<&FileEntry> {
        self.table.get(fd as usize)?.as_ref()
    }

    pub fn get_mut(&mut self, fd: FileDescriptor) -> Option<&mut FileEntry> {
        self.table.get_mut(fd as usize)?.as_mut()
    }

    /// Closes a file descriptor
    pub fn close(&mut self, fd: FileDescriptor) -> Option<FileEntry> {
        let entry = self.table.get_mut(fd as usize)?.take()?;
        self.fds_in_use -= 1;
        Some(entry)
    }

    /// Closes all close-on-exec descriptors.
    pub fn close_cloexec(&mut self) {
        for entry in self.table.iter_mut() {
            if let Some(e) = entry {
                if e.cloexec {
                    *entry = None;
                    self.fds_in_use -= 1;
                }
            }
        }
    }
}
