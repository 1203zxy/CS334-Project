use super::{Inode, InodeType};
use crate::error::{Errno, Error, Result};
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
use ostd::sync::Mutex;

#[derive(Clone, Copy, Default)]
pub struct Credentials {
    pub uid: u32,
    pub gid: u32,
}

#[derive(Clone, Copy)]
pub struct Permissions {
    pub owner: Credentials,
    pub mode: u32,
}

impl Credentials {
    pub fn check(self, node: &dyn Inode, want: u32) -> Result<()> {
        let Permissions { owner, mode } = node.permissions()?;
        if self.uid == 0
            && (want & 1 == 0 || node.typ() == InodeType::Directory || mode & 0o111 != 0)
        {
            return Ok(());
        }
        let shift = if self.uid == owner.uid {
            6
        } else if self.gid == owner.gid {
            3
        } else {
            0
        };
        if (mode >> shift) & want == want {
            Ok(())
        } else {
            Err(Error::new(Errno::EACCES))
        }
    }
}

pub struct FsContext {
    pub cred: Credentials,
    pub cwd: Mutex<Arc<dyn Inode>>,
    pub mask: AtomicU32,
}
impl FsContext {
    pub fn new(cred: Credentials, dir: Arc<dyn Inode>) -> Self {
        Self {
            cred,
            cwd: Mutex::new(dir),
            mask: AtomicU32::new(0o022),
        }
    }
    pub fn fork(&self) -> Self {
        Self {
            cred: self.cred,
            cwd: Mutex::new(self.cwd.lock().clone()),
            mask: AtomicU32::new(self.mask.load(Relaxed)),
        }
    }
    pub fn permissions(&self, mode: usize) -> Permissions {
        Permissions {
            owner: self.cred,
            mode: mode as u32 & 0o777 & !self.mask.load(Relaxed),
        }
    }
}
