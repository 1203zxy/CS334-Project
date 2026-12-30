use align_ext::AlignExt;
use alloc::{boxed::Box, sync::Arc, vec, vec::Vec};
use ostd::{
    arch::cpu::context::UserContext,
    mm::{PAGE_SIZE, PageFlags, VmIo},
    user::UserContextApi,
};

use crate::{
    error::{Errno, Error, Result},
    mm::{MemorySpace, area::VmArea, fault::AllocationPageFaultHandler},
    process::USER_STACK_SIZE,
};

const STACK_TOP: usize = 0x3fff_f000;
pub(super) const SIGRETURN: usize = STACK_TOP;
const MAX_IMAGE: usize = 64 * 1024 * 1024;
const PIE_BASE: usize = 0x2000_0000;
const INTERP_BASE: usize = 0x3e00_0000;
const STACK_TOP_PAGES: usize = 4;

fn format_error() -> Error {
    Error::new(Errno::ENOEXEC)
}

fn header(image: &[u8]) -> Result<(usize, u16, usize, usize, usize, u16)> {
    // ELF64, little endian, executable and RISC-V.
    if image.len() < 64
        || image.get(..7) != Some(b"\x7fELF\x02\x01\x01")
        || image[18..20] != [243, 0]
    {
        return Err(format_error());
    }
    let load16 = |offset| u16::from_le_bytes(image[offset..offset + 2].try_into().unwrap());
    let load64 = |offset| u64::from_le_bytes(image[offset..offset + 8].try_into().unwrap());
    let e_type = load16(16);
    let entry = load64(24) as usize;
    let table = load64(32) as usize;
    let phentsize = load16(54);
    let count = load16(56) as usize;
    if (e_type != 2 && e_type != 3)
        || phentsize != 56
        || count == 0
        || count > 128
        || table
            .checked_add(count * 56)
            .is_none_or(|end| end > image.len())
    {
        return Err(format_error());
    }
    Ok((e_type as usize, phentsize, table, count, entry, 0))
}

/// Returns the pathname of the program interpreter, if any.
pub fn interp_path(program: &[u8]) -> Result<Option<Vec<u8>>> {
    let (_, _, table, count, _, _) = header(program)?;
    let load64 = |offset| u64::from_le_bytes(program[offset..offset + 8].try_into().unwrap());
    for i in 0..count {
        let at = table + i * 56;
        if u32::from_le_bytes(program[at..at + 4].try_into().unwrap()) != 3 {
            continue;
        }
        let offset = load64(at + 8) as usize;
        let len = load64(at + 32) as usize;
        if len == 0 || len > 4096 {
            return Err(format_error());
        }
        let bytes = program
            .get(offset..offset.checked_add(len).ok_or_else(format_error)?)
            .ok_or_else(format_error)?;
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        return Ok(Some(bytes[..end].to_vec()));
    }
    Ok(None)
}

struct LoadedImage {
    entry: usize,
    phdr: usize,
}

fn load_image(space: &MemorySpace, image: &[u8], fixed_base: usize, pages: &mut usize) -> Result<LoadedImage> {
    let (e_type, _, table, count, entry, _) = header(image)?;
    let bias = if e_type == 3 { fixed_base } else { 0 };
    let load64 = |offset| u64::from_le_bytes(image[offset..offset + 8].try_into().unwrap());
    let load32 = |offset| u32::from_le_bytes(image[offset..offset + 4].try_into().unwrap());
    let load16 = |offset| u16::from_le_bytes(image[offset..offset + 2].try_into().unwrap());

    let mut runtime_entry = bias.checked_add(entry).ok_or_else(format_error)?;
    let mut entry_executable = false;
    let mut phdr = None;
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut has_tls = false;

    for i in 0..count {
        let at = table + i * 56;
        let kind = load32(at);
        let elf_flags = load32(at + 4);
        let offset = load64(at + 8) as usize;
        let va = load64(at + 16) as usize;
        let len = load64(at + 32) as usize;
        let mem = load64(at + 40) as usize;
        if kind == 7 {
            has_tls = true;
            continue;
        }
        if kind != 1 || (mem == 0 && len == 0) {
            continue;
        }
        if len > mem {
            return Err(format_error());
        }
        let runtime_va = bias.checked_add(va).ok_or_else(format_error)?;
        let end = runtime_va.checked_add(mem).ok_or_else(format_error)?;
        if runtime_va < PAGE_SIZE || end >= STACK_TOP - USER_STACK_SIZE {
            return Err(format_error());
        }
        let source = image
            .get(offset..offset.checked_add(len).ok_or_else(format_error)?)
            .ok_or_else(format_error)?;
        let start_page = runtime_va.align_down(PAGE_SIZE);
        let end_page = end.align_up(PAGE_SIZE);
        if ranges
            .iter()
            .any(|&(start, last)| start_page < last && start < end_page)
        {
            return Err(format_error());
        }
        let mut flags = PageFlags::empty();
        if elf_flags & 4 != 0 {
            flags |= PageFlags::R;
        }
        if elf_flags & 2 != 0 {
            flags |= PageFlags::RW;
        }
        if elf_flags & 1 != 0 {
            if flags.contains(PageFlags::W) {
                return Err(format_error());
            }
            flags |= PageFlags::X;
            entry_executable |= (runtime_va..end).contains(&runtime_entry);
        }
        ranges.push((start_page, end_page));
        let n = (end_page - start_page) / PAGE_SIZE;
        *pages += n;
        if *pages > MAX_IMAGE / PAGE_SIZE {
            return Err(format_error());
        }
        // We map ELF segments eagerly. The anonymous VMA metadata is still
        // registered so that the mapping can be split/unmapped/protected.
        let segment_area = VmArea::new(start_page, n, flags);
        let mut area = segment_area;
        area.set_shared(false);
        let frames = space.map(area)?;
        frames
            .write_bytes(runtime_va - start_page, source)
            .map_err(|_| format_error())?;
        if table >= offset && table + count * 56 <= offset + len {
            let candidate = runtime_va + (table - offset);
            if phdr.is_none() {
                phdr = Some(candidate);
            }
        }
    }

    // PT_PHDR is authoritative if present.
    for i in 0..count {
        let at = table + i * 56;
        if load32(at) == 6 {
            let va = load64(at + 16) as usize;
            phdr = Some(bias + va);
        }
    }

    if !entry_executable {
        return Err(format_error());
    }
    let _ = has_tls;
    let _ = load16; // keep the closure available for future p_flags checks
    if runtime_entry == 0 && e_type == 2 {
        runtime_entry = entry;
    }
    Ok(LoadedImage {
        entry: runtime_entry,
        phdr: phdr.unwrap_or(0),
    })
}

pub fn create_user_space(
    program: &[u8],
    interpreter: Option<&[u8]>,
    path: &[u8],
    args: &[Vec<u8>],
    env: &[Vec<u8>],
    ids: (u32, u32, u32, u32),
) -> Result<(MemorySpace, UserContext)> {
    let space = MemorySpace::new();
    let mut pages = 0usize;
    let main = load_image(&space, program, PIE_BASE, &mut pages)?;
    let (interp_entry, interp_base) = match interpreter {
        Some(image) => {
            let loaded = load_image(&space, image, INTERP_BASE, &mut pages)?;
            (Some(loaded.entry), INTERP_BASE)
        }
        None => (None, 0),
    };
    let entry = interp_entry.unwrap_or(main.entry);

    let top_page = STACK_TOP - STACK_TOP_PAGES * PAGE_SIZE;
    let mut stack = Box::new([0u8; STACK_TOP_PAGES * PAGE_SIZE]);
    let mut data = stack.len();
    let mut words: Vec<usize> = vec![args.len()];
    let mut push_string = |bytes: &[u8]| -> Result<usize> {
        data = data
            .checked_sub(bytes.len() + 1)
            .ok_or_else(|| Error::new(Errno::E2BIG))?;
        stack[data..data + bytes.len()].copy_from_slice(bytes);
        stack[data + bytes.len()] = 0;
        Ok(top_page + data)
    };
    let mut argv_ptrs = Vec::new();
    for text in args {
        argv_ptrs.push(push_string(text)?);
    }
    let mut envp_ptrs = Vec::new();
    for text in env {
        envp_ptrs.push(push_string(text)?);
    }
    let execfn = push_string(path)?;
    let platform = push_string(b"riscv64")?;

    data = data
        .checked_sub(16)
        .ok_or_else(|| Error::new(Errno::E2BIG))?;
    let entropy = ostd::timer::Jiffies::elapsed().as_u64();
    stack[data..data + 8].copy_from_slice(&entropy.to_le_bytes());
    stack[data + 8..data + 16].copy_from_slice(&(!entropy).to_le_bytes());
    let random_ptr = top_page + data;

    // Rebuild the vector with pointers now that all strings are placed.
    words.clear();
    words.push(args.len());
    words.extend(argv_ptrs);
    words.push(0);
    words.extend(envp_ptrs);
    words.push(0);
    // AT_HWCAP: IMAFDC (rv64gc)
    const HWCAP: usize = 0x7d;
    let auxv: [usize; 36] = [
        3, main.phdr, // AT_PHDR
        4, 56,        // AT_PHENT
        5, 0,         // AT_PHNUM, patched below
        6, PAGE_SIZE, // AT_PAGESZ
        7, interp_base, // AT_BASE
        8, 0, // AT_FLAGS
        9, main.entry, // AT_ENTRY
        11, ids.0 as usize, // AT_UID
        12, ids.1 as usize, // AT_EUID
        13, ids.2 as usize, // AT_GID
        14, ids.3 as usize, // AT_EGID
        15, platform, // AT_PLATFORM
        16, HWCAP, // AT_HWCAP
        17, 100, // AT_CLKTCK
        23, 0, // AT_SECURE
        25, random_ptr, // AT_RANDOM
        26, 0, // AT_HWCAP2
        31, execfn, // AT_EXECFN
    ];
    // Patch AT_PHNUM.
    let mut auxv = auxv;
    let phnum = {
        let (_, _, _, count, _, _) = header(program)?;
        count
    };
    auxv[5] = phnum;
    words.extend(auxv);
    words.extend([0usize, 0usize]);

    let sp = data
        .checked_sub(words.len() * 8)
        .ok_or_else(|| Error::new(Errno::E2BIG))?
        & !15;
    for (slot, value) in stack[sp..].chunks_exact_mut(8).zip(words) {
        slot.copy_from_slice(&value.to_le_bytes());
    }

    // Lazy stack below the eagerly mapped top pages.
    let lazy_pages = usize::from(USER_STACK_SIZE / PAGE_SIZE) - STACK_TOP_PAGES;
    space.add_area(VmArea::new_with_handler(
        STACK_TOP - USER_STACK_SIZE,
        lazy_pages,
        PageFlags::RW,
        Arc::new(AllocationPageFaultHandler),
    ));
    space
        .map(VmArea::new(top_page, STACK_TOP_PAGES, PageFlags::RW))?
        .write_bytes(0, stack.as_slice())
        .map_err(|_| format_error())?;
    // RV64 rt_sigreturn trampoline. The user stack stays non-executable.
    space
        .map(VmArea::new(SIGRETURN, 1, PageFlags::R | PageFlags::X))?
        .write_bytes(0, &[0x93, 0x08, 0xb0, 0x08, 0x73, 0, 0, 0])
        .map_err(|_| format_error())?;
    let mut context = UserContext::default();
    context.set_stack_pointer(top_page + sp);
    context.set_instruction_pointer(entry);
    Ok((space, context))
}
