// SPDX-License-Identifier: MPL-2.0
//! Public selftest transport. Student kernels extend the execution adapter here.

use crate::user::{self, LoadError, Stop};
use alloc::vec::Vec;
use ostd::boot::boot_info;

const LD_LINUX: &[u8] = include_bytes!("../resources/agent/gnu/ld-linux-riscv64-lp64d.so.1");
const LIBC: &[u8] = include_bytes!("../resources/agent/gnu/libc.so.6");
const LIBM: &[u8] = include_bytes!("../resources/agent/gnu/libm.so.6");
const LIBGCC: &[u8] = include_bytes!("../resources/agent/gnu/libgcc_s.so.1");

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

// Populate the volatile namespace from the initrd. Never overwrite persistent
// files in /disk when booting a second time.
fn install_file(
    path: &str,
    bytes: &[u8],
    mode: u32,
) -> crate::error::Result<alloc::sync::Arc<dyn crate::fs::Inode>> {
    use crate::{
        error::{Errno, Error},
        fs::{InodeType, ROOT, access::Permissions},
    };
    use ostd::mm::VmReader;
    let invalid = || Error::new(Errno::EINVAL);
    let path = path.strip_prefix('/').ok_or_else(invalid)?;
    if path == "disk" || path.starts_with("disk/") {
        return Err(invalid());
    }
    let mut parts = path.split('/').peekable();
    let mut parent = ROOT.get().ok_or_else(invalid)?.root_inode();
    while let Some(part) = parts.next() {
        if matches!(part, "" | "." | "..") {
            return Err(invalid());
        }
        if parts.peek().is_none() {
            let node = match parent.lookup(part) {
                Ok(node) => {
                    if node.typ() == InodeType::Directory {
                        return Err(Error::new(Errno::EISDIR));
                    }
                    let _ = node.truncate(0);
                    node
                }
                Err(e) if e.code == Errno::ENOENT => parent.create_with(
                    part,
                    InodeType::File,
                    Permissions {
                        owner: Default::default(),
                        mode,
                    },
                )?,
                Err(e) => return Err(e),
            };
            if node.write_at(0, VmReader::from(bytes).to_fallible())? != bytes.len() {
                return Err(Error::new(Errno::EIO));
            }
            let _ = node.chmod(mode);
            return Ok(node);
        }
        parent = match parent.lookup(part) {
            Ok(node) => node,
            Err(e) if e.code == Errno::ENOENT => parent.create(part, InodeType::Directory)?,
            Err(e) => return Err(e),
        };
    }
    Err(invalid())
}

fn install_runtime(cred: crate::fs::access::Credentials) -> crate::error::Result<()> {
    let libraries = [
        ("/lib/ld-linux-riscv64-lp64d.so.1", LD_LINUX),
        ("/lib/libc.so.6", LIBC),
        ("/lib/libm.so.6", LIBM),
        ("/lib/libgcc_s.so.1", LIBGCC),
        ("/lib/riscv64-linux-gnu/ld-linux-riscv64-lp64d.so.1", LD_LINUX),
        ("/lib/riscv64-linux-gnu/libc.so.6", LIBC),
        ("/lib/riscv64-linux-gnu/libm.so.6", LIBM),
        ("/lib/riscv64-linux-gnu/libgcc_s.so.1", LIBGCC),
    ];
    let _ = cred;
    for (path, bytes) in libraries {
        install_file(path, bytes, 0o755)?;
    }
    Ok(())
}

// Static libc programs initialize TLS from the program headers supplied by Process.
fn run_process(
    request: &Request<'_>,
    program: &[u8],
    args: &[&[u8]],
    env: &[&[u8]],
) -> Option<(Outcome, bool)> {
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

    let root = fs::ROOT.get()?.root_inode();
    for name in ["ram", "tmp"] {
        root.create_with(
            name,
            InodeType::Directory,
            Permissions {
                owner: cred,
                mode: 0o755,
            },
        )
        .ok()?;
    }
    // Supply a home directory for libc account lookup without changing argv or env.
    let account = alloc::format!("user:x:{}:{}:user:/ram:/bin/sh\n", cred.uid, cred.gid);
    install_file("/etc/passwd", account.as_bytes(), 0o644).ok()?;
    for (key, data) in request.items() {
        if let Some(raw) = key.strip_prefix(b"file:") {
            let dest = core::str::from_utf8(raw).ok()?;
            let mode = if dest.starts_with("/bin/") || dest.starts_with("/opt/final/bin/") {
                0o755
            } else {
                0o644
            };
            install_file(dest, data, mode).ok()?;
        }
    }
    install_runtime(cred).ok()?;
    let path_str = core::str::from_utf8(path).ok()?;
    install_file(path_str, program, 0o755).ok()?;
    let mut dir = root.clone();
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
    // Batch launches have no terminal input. Keep the serial control channel
    // separate from stdin and preserve the interactive VirtIO console.
    let stdin = if let Some(data) = request.file(b"stdin") {
        let node = install_file("/.stdin", data, 0o400).ok()?;
        root.unlink(".stdin", false).ok()?;
        Some(node)
    } else if !crate::console::has_virtio() {
        Some(root.lookup("dev").ok()?.lookup("null").ok()?)
    } else {
        None
    };
    if let Some(node) = stdin {
        let input = fs::util::FileInode::open(node, true, false, false);
        let mut table = process.file_table();
        table.close(0)?;
        table
            .insert(fs::file_table::FileEntry::new(alloc::sync::Arc::new(input)))
            .ok()?;
    }
    if request.file(b"plic").is_some() {
        process.service.enable();
    }
    process.run();
    let status = process.join();
    let outcome = if status & 127 == 0 {
        Outcome::Exit((status >> 8) as usize)
    } else {
        Outcome::Fault
    };
    Some((outcome, process.service.delivered()))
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

    // The ABI probe intentionally uses the kernel's minimal user-mode probe
    // loader and does not need a filesystem. Every real application and
    // compatibility case runs as a process.
    if case == "abi" {
        let image = user::load_args(program, &args, &env);
        ostd::early_println!("COURSE {} {} begin", nonce, case);
        return match image {
            Ok(image) => match image.run() {
                Stop::Exit(code) => Outcome::Exit(code),
                _ => Outcome::Fault,
            },
            Err(error) => Outcome::Load(error),
        };
    }

    let mount = prepare_fs(request);
    match &mount {
        Err(e) => ostd::early_println!("VFS mount failed {:?}", e.code),
        Ok(Some(_)) => ostd::early_println!("VFS /disk backend=ext4 virtio-blk"),
        Ok(None) => {}
    }
    ostd::early_println!("COURSE {} {} begin", nonce, case);
    let Ok(disk) = mount else {
        return Outcome::Fault;
    };
    if let Some(raw) = request.file(b"plic") {
        let parent = core::str::from_utf8(raw).ok().and_then(|s| s.parse().ok());
        let network = request.file(b"network").filter(|s| !s.is_empty()).unwrap_or(b"192.0.2.2/30");
        if !parent.is_some_and(|id| crate::net::attach(id, network).is_ok()) {
            return Outcome::Fault;
        }
    }
    let (outcome, stopped) = run_process(request, program, &args, &env)
        .unwrap_or((Outcome::Fault, false));
    crate::net::finish(stopped);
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
    // Course applications and Ext4 share the platform wall clock.
    crate::drivers::rtc::init()?;
    let ram = fs::ramfs::RamFS::new();
    ram.install_null()?;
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
