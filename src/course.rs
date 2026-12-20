// SPDX-License-Identifier: MPL-2.0
//! Public selftest transport. Student kernels extend the execution adapter here.

use crate::user::{self, LoadError, Stop};
use alloc::vec::Vec;
use ostd::boot::boot_info;

pub(crate) struct Request<'a> {
    files: &'a [u8],
}

impl<'a> Request<'a> {
    fn items(&self) -> impl Iterator<Item = (&'a [u8], &'a [u8])> {
        let mut remaining = self.files;
        core::iter::from_fn(move || {
            if remaining.is_empty() {
                return None;
            }
            let size = |at| u32::from_le_bytes(remaining[at..at + 4].try_into().unwrap()) as usize;
            let name = size(0);
            let data = size(4);
            let item = (
                &remaining[8..8 + name],
                &remaining[8 + name..8 + name + data],
            );
            remaining = &remaining[8 + name + data..];
            Some(item)
        })
    }

    pub(crate) fn file(&self, name: &[u8]) -> Option<&'a [u8]> {
        self.items()
            .find(|(key, _)| *key == name)
            .map(|(_, value)| value)
    }

    fn parse(raw: &'a [u8]) -> Option<Self> {
        let files = raw.strip_prefix(b"OSLAB02\0")?;
        let mut bytes = files;
        let mut count = 0;
        while !bytes.is_empty() {
            let name = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
            let len = u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?) as usize;
            count += 1;
            if name == 0 || name > 128 || count > 32 {
                return None;
            }
            bytes = bytes.get(8 + name + len..)?;
        }
        Some(Self { files })
    }
}

enum Outcome {
    Exit(usize),
    Load(LoadError),
    Fault,
}

// Static libc programs initialize TLS from the program headers supplied by Process.
fn run_process(
    request: &Request<'_>,
    program: &[u8],
    args: &[&[u8]],
    env: &[&[u8]],
) -> Option<Outcome> {
    use crate::fs::{
        self, InodeType,
        access::{Credentials, FsContext, Permissions},
    };
    let number = |key| {
        core::str::from_utf8(request.file(key)?)
            .ok()?
            .parse::<u32>()
            .ok()
    };
    let cred = Credentials {
        uid: number(b"uid")?,
        gid: number(b"gid")?,
    };
    let cwd = core::str::from_utf8(request.file(b"cwd")?).ok()?;
    let path = request.file(b"program_path")?;

    let mut dir = fs::ROOT.get()?.root_inode();
    for name in cwd.split('/').filter(|s| !s.is_empty()) {
        dir = match dir.lookup(name) {
            Ok(node) if node.typ() == InodeType::Directory => node,
            Err(e) if e.code == crate::error::Errno::ENOENT => dir
                .create_with(
                    name,
                    InodeType::Directory,
                    Permissions {
                        owner: cred,
                        mode: 0o755,
                    },
                )
                .ok()?,
            _ => return None,
        };
    }

    let owned = |list: &[&[u8]]| list.iter().map(|v| v.to_vec()).collect::<Vec<_>>();
    let process = crate::process::Process::spawn(
        program,
        path,
        &owned(args),
        &owned(env),
        FsContext::new(cred, dir),
    )
    .ok()?;
    process.run();
    let status = process.join();
    Some(if status & 127 == 0 {
        Outcome::Exit((status >> 8) as usize)
    } else {
        Outcome::Fault
    })
}

fn execute(request: &Request<'_>, nonce: &str, case: &str) -> Outcome {
    let program = request.file(b"program").expect("missing course program");
    let split = |key| -> Vec<&[u8]> {
        request
            .file(key)
            .into_iter()
            .flat_map(|bytes| bytes.split(|&b| b == 0))
            .filter(|arg| !arg.is_empty())
            .collect()
    };
    let args = split(b"argv");
    let env = split(b"env");
    // Only the full process adapter needs a filesystem. Standalone ABI
    // probes run without a mounted namespace or a formatted disk.
    let image = user::load_args(program, &args, &env);
    let mount = if matches!(image, Err(LoadError::TlsSegment)) {
        prepare_fs(request)
    } else {
        Ok(None)
    };
    match &mount {
        Err(e) => ostd::early_println!("VFS mount failed {:?}", e.code),
        Ok(Some(_)) => ostd::early_println!("VFS /disk backend=ext4 virtio-blk"),
        Ok(None) => {}
    }
    ostd::early_println!("COURSE {} {} begin", nonce, case);
    let Ok(disk) = mount else {
        return Outcome::Fault;
    };
    let outcome = match image {
        Err(LoadError::TlsSegment) => {
            run_process(request, program, &args, &env).unwrap_or(Outcome::Fault)
        }
        Err(error) => Outcome::Load(error),
        Ok(image) => match image.run() {
            Stop::Exit(code) => Outcome::Exit(code),
            _ => Outcome::Fault,
        },
    };
    if let Some(disk) = disk {
        if let Err(e) = disk.unmount() {
            ostd::early_println!("VFS unmount failed {:?}", e.code);
            return Outcome::Fault;
        }
    }
    outcome
}

pub(crate) fn probe() {
    let info = boot_info();
    let Some(nonce) = info
        .kernel_cmdline
        .split_ascii_whitespace()
        .find_map(|a| a.strip_prefix("course_nonce="))
    else {
        return;
    };
    assert!(nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit()));
    let request = Request::parse(info.initramfs.expect("course initrd")).expect("course request");
    let case = core::str::from_utf8(request.file(b"case").expect("missing case")).unwrap();
    assert!(
        case.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b))
    );
    match execute(&request, nonce, case) {
        Outcome::Exit(code) => ostd::early_println!("COURSE {} {} exit {}", nonce, case, code),
        Outcome::Load(LoadError::TlsSegment) => {
            ostd::early_println!("COURSE {} {} blocked PT_TLS", nonce, case)
        }
        Outcome::Load(LoadError::ImageLimit) => {
            ostd::early_println!("COURSE {} {} blocked image_limit", nonce, case)
        }
        Outcome::Load(error) => {
            ostd::early_println!("COURSE {} {} load_error {:?}", nonce, case, error)
        }
        Outcome::Fault => ostd::early_println!("COURSE {} {} user_fault", nonce, case),
    }
}

fn prepare_fs(
    request: &Request<'_>,
) -> crate::error::Result<Option<alloc::sync::Arc<crate::fs::ext4::Mount>>> {
    use crate::fs::{self, FileSystem};
    let ram = fs::ramfs::RamFS::new();
    let mut mount = None;
    match crate::drivers::blk::BlockDevice::open() {
        Ok(device) => {
            let disk = fs::ext4::Mount::open(device, &ram.root_inode())?;
            ram.mount("disk", disk.root()?)?;
            mount = Some(disk);
        }
        Err(e)
            if e.code == crate::error::Errno::ENODEV
                && !request
                    .file(b"cwd")
                    .is_some_and(|s| s == b"/disk" || s.starts_with(b"/disk/")) => {}
        Err(e) => return Err(e),
    }
    fs::ROOT.call_once(|| alloc::boxed::Box::new(ram));
    Ok(mount)
}
