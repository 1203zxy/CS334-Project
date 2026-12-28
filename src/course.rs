// SPDX-License-Identifier: MPL-2.0
//! Public selftest transport. Student kernels extend the execution adapter here.

use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::string::{String, ToString};
use core::str;

use ostd::boot::boot_info;
use ostd::mm::VmReader;

use crate::fs::file_table::{FileEntry, FileTable, O_RDONLY};
use crate::fs::FileLike;
use crate::fs::pipe::{Pipe, PipeReader};
use crate::fs;
use crate::process::{Credentials, Process};
use crate::user::LoadError;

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
            let item = (&remaining[8..8 + name], &remaining[8 + name..8 + name + data]);
            remaining = &remaining[8 + name + data..];
            Some(item)
        })
    }

    pub(crate) fn file(&self, name: &[u8]) -> Option<&'a [u8]> {
        self.items().find(|(key, _)| *key == name).map(|(_, value)| value)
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

fn parse_uid(bytes: Option<&[u8]>, default: u32) -> u32 {
    bytes
        .and_then(|b| str::from_utf8(b).ok())
        .and_then(|s| s.trim().parse::<u32>().ok())
        .unwrap_or(default)
}

fn ensure_parent(path: &str) {
    if let Some((parent, _)) = path.rsplit_once('/') {
        if !parent.is_empty() {
            let _ = fs::mkdir_all(parent, 0o755);
        }
    }
}

fn install_fixtures(request: &Request<'_>) {
    for (key, data) in request.items() {
        let Some(path) = key.strip_prefix(b"file:") else {
            continue;
        };
        let Ok(path) = str::from_utf8(path) else {
            continue;
        };
        ensure_parent(path);
        let mode = if path.starts_with("/bin/") || path.starts_with("/opt/final/bin/") {
            0o755
        } else {
            0o644
        };
        let _ = fs::write_abs(path, data, mode);
    }
}

fn execute(request: &Request<'_>) -> Outcome {
    let program = request.file(b"program").expect("missing course program");
    let split = |key| -> Vec<Vec<u8>> {
        request
            .file(key)
            .into_iter()
            .flat_map(|bytes| bytes.split(|&b| b == 0))
            .filter(|arg| !arg.is_empty())
            .map(|arg| arg.to_vec())
            .collect()
    };
    let mut args = split(b"argv");
    let env = split(b"env");
    let program_path = request
        .file(b"program_path")
        .and_then(|b| core::str::from_utf8(b).ok())
        .unwrap_or("/bin/prog")
        .to_string();
    let cwd = request
        .file(b"cwd")
        .and_then(|b| core::str::from_utf8(b).ok())
        .unwrap_or("/disk")
        .to_string();
    let uid = parse_uid(request.file(b"uid"), 0);
    let gid = parse_uid(request.file(b"gid"), 0);
    if args.is_empty() {
        args.push(program_path.as_bytes().to_vec());
    }

    install_fixtures(request);
    ensure_parent(&program_path);
    let _ = fs::write_abs(&program_path, program, 0o755);
    let _ = fs::mkdir_all(&cwd, 0o755);
    // The test working directory lives on the course disk; it is owned by the
    // requested user rather than the kernel's root account.
    if cwd == "/disk" || cwd.starts_with("/disk/") {
        if let Ok(disk) = fs::lookup_abs("/disk") {
            let _ = disk.chown(Some(uid), Some(gid));
        }
        let mut prefix = String::new();
        for part in cwd.split('/').filter(|part| !part.is_empty()) {
            prefix.push('/');
            prefix.push_str(part);
            if let Ok(dir) = fs::lookup_abs(&prefix) {
                let _ = dir.chown(Some(uid), Some(gid));
            }
        }
    }

    let mut table = FileTable::new_with_standard_io();
    // stdin payload is delivered through a pipe so programs observe EOF once it
    // has been consumed.
    let _keep_reader: Option<Arc<PipeReader>> = if let Some(stdin) = request.file(b"stdin") {
        let (reader, writer) = Pipe::new_pair();
        if !stdin.is_empty() {
            let _ = writer.write(VmReader::from(stdin).to_fallible());
        }
        drop(writer);
        let _ = table.install(0, FileEntry::with_flags(reader.clone(), O_RDONLY));
        Some(reader)
    } else {
        None
    };

    // The default standard IO objects consult the console driver selected by
    // `console::init`. When the request asks for the VirtIO terminal, the
    // console module has already bound its RX/TX queues to the virtconsole.
    // Only serial and virtio terminals exist; both are handled by the standard
    // IO objects (`console::init` selects the VirtIO console when present).

    let creds = Credentials::new(uid, gid);
    match Process::spawn(
        program,
        None,
        program_path.as_bytes(),
        &args,
        &env,
        creds,
        &cwd,
        0o022,
        table,
    ) {
        Err(_) => Outcome::Load(LoadError::Format),
        Ok(process) => {
            process.run();
            let status = process.join();
            if status & 0x7f != 0 {
                Outcome::Fault
            } else {
                Outcome::Exit(((status >> 8) & 0xff) as usize)
            }
        }
    }
}

pub(crate) fn probe() {
    let info = boot_info();
    let Some(nonce) = info.kernel_cmdline.split_ascii_whitespace()
        .find_map(|a| a.strip_prefix("course_nonce=")) else { return };
    assert!(nonce.len() == 32 && nonce.bytes().all(|b| b.is_ascii_hexdigit()));
    let request = Request::parse(info.initramfs.expect("course initrd")).expect("course request");
    let case = core::str::from_utf8(request.file(b"case").expect("missing case")).unwrap();
    assert!(case.bytes().all(|b| b.is_ascii_alphanumeric() || b".-_".contains(&b)));
    ostd::early_println!("COURSE {} {} begin", nonce, case);
    match execute(&request) {
        Outcome::Exit(code) => ostd::early_println!("COURSE {} {} exit {}", nonce, case, code),
        Outcome::Load(LoadError::TlsSegment) => ostd::early_println!("COURSE {} {} blocked PT_TLS", nonce, case),
        Outcome::Load(LoadError::ImageLimit) => ostd::early_println!("COURSE {} {} blocked image_limit", nonce, case),
        Outcome::Load(error) => ostd::early_println!("COURSE {} {} load_error {:?}", nonce, case, error),
        Outcome::Fault => ostd::early_println!("COURSE {} {} user_fault", nonce, case),
    }
}
