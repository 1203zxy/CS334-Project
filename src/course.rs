// SPDX-License-Identifier: MPL-2.0
//! Public selftest transport. Student kernels extend the execution adapter here.

use alloc::vec::Vec;
use ostd::boot::boot_info;
use crate::user::{self, LoadError, Stop};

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

fn execute(request: &Request<'_>) -> Outcome {
    let program = request.file(b"program").expect("missing course program");
    let split = |key| -> Vec<&[u8]> {
        request.file(key).into_iter().flat_map(|bytes| bytes.split(|&b| b == 0))
            .filter(|arg| !arg.is_empty()).collect()
    };
    let args = split(b"argv");
    let env = split(b"env");
    // TODO(student): Replace this adapter with process spawn and wait. Install
    // resources at the requested paths, connect stdin and real console FDs,
    // use the specified UID/GID, and set up the requested disk/network.
    // Return only after actual exit and cleanup. Preserve the protocol below.
    match user::load_args(program, &args, &env) {
        Err(error) => Outcome::Load(error),
        Ok(image) => match image.run() {
            Stop::Exit(code) => Outcome::Exit(code),
            _ => Outcome::Fault,
        },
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
