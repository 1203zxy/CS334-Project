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
const MAX_IMAGE: usize = 16 * 1024 * 1024;

pub fn create_user_space(
    program: &[u8],
    path: &[u8],
    args: &[Vec<u8>],
    env: &[Vec<u8>],
    cred: crate::fs::access::Credentials,
) -> Result<(MemorySpace, UserContext)> {
    let format = || Error::new(Errno::ENOEXEC);
    // ELF64, little endian, executable and RISC-V.
    if program.len() < 64 || program.get(..7) != Some(b"\x7fELF\x02\x01\x01")
        || program[16..20] != [2, 0, 243, 0] {
        return Err(format());
    }
    let load16 = |offset| u16::from_le_bytes(program[offset..offset + 2].try_into().unwrap());
    let load32 = |offset| u32::from_le_bytes(program[offset..offset + 4].try_into().unwrap());
    let load64 = |offset| u64::from_le_bytes(program[offset..offset + 8].try_into().unwrap());
    let table = load64(32) as usize;
    let count = load16(56) as usize;
    if load16(54) != 56 || count == 0 || count > 128
        || table.checked_add(count * 56).is_none_or(|end| end > program.len()) {
        return Err(format());
    }

    let space = MemorySpace::new();
    let entry = load64(24) as usize;
    let mut entry_executable = false;
    let mut phdr = None;
    let mut mapped = Vec::new();
    let mut pages = 0;
    for i in 0..count {
        let at = table + i * 56;
        match load32(at) {
            3 => return Err(Error::new(Errno::ENOSYS)),
            1 => {}
            _ => continue,
        }
        let elf_flags = load32(at + 4);
        let va = load64(at + 16) as usize;
        let offset = load64(at + 8) as usize;
        let len = load64(at + 32) as usize;
        let mem = load64(at + 40) as usize;
        if mem == 0 && len == 0 { continue; }
        let end = va.checked_add(mem).ok_or_else(format)?;
        if va < PAGE_SIZE || end >= STACK_TOP - USER_STACK_SIZE || len > mem {
            return Err(format());
        }
        let source = program.get(offset..offset.checked_add(len).ok_or_else(format)?).ok_or_else(format)?;
        let start_page = va.align_down(PAGE_SIZE);
        let end_page = end.align_up(PAGE_SIZE);
        if mapped.iter().any(|&(start, last)| start_page < last && start < end_page) {
            return Err(format());
        }
        let mut flags = PageFlags::empty();
        if elf_flags & 4 != 0 { flags |= PageFlags::R; }
        if elf_flags & 2 != 0 { flags |= PageFlags::RW; }
        if elf_flags & 1 != 0 {
            if flags.contains(PageFlags::W) { return Err(format()); }
            flags |= PageFlags::X;
            entry_executable |= (va..end).contains(&entry);
        }
        mapped.push((start_page, end_page));
        let n = (end_page - start_page) / PAGE_SIZE;
        pages += n;
        if pages > MAX_IMAGE / PAGE_SIZE { return Err(format()); }
        let frames = space.map(VmArea::new(start_page, n, flags));
        frames.write_bytes(va - start_page, source).map_err(|_| format())?;
        if table >= offset && table + count * 56 <= offset + len {
            phdr = Some(va + table - offset);
        }
    }
    if !entry_executable { return Err(format()); }

    let top_page = STACK_TOP - PAGE_SIZE;
    let mut stack = Box::new([0u8; PAGE_SIZE]);
    let mut data = PAGE_SIZE;
    let mut words = vec![args.len()];
    let mut push_string = |bytes: &[u8]| -> Result<usize> {
        data = data.checked_sub(bytes.len() + 1).ok_or_else(|| Error::new(Errno::E2BIG))?;
        stack[data..data + bytes.len()].copy_from_slice(bytes);
        Ok(top_page + data)
    };
    for list in [args, env] {
        for text in list {
            words.push(push_string(text)?);
        }
        words.push(0);
    }
    let execfn = push_string(path)?;
    data = data.checked_sub(16).ok_or_else(|| Error::new(Errno::E2BIG))?;
    let entropy = ostd::timer::Jiffies::elapsed().as_u64();
    stack[data..data + 8].copy_from_slice(&entropy.to_le_bytes());
    stack[data + 8..data + 16].copy_from_slice(&(!entropy).to_le_bytes());
    words.extend([3, phdr.unwrap_or(0), 4, 56, 5, count, 6, PAGE_SIZE, 9, entry,
                  11, cred.uid as usize, 12, cred.uid as usize, 13, cred.gid as usize, 14, cred.gid as usize, 25, top_page + data, 31, execfn, 0, 0]);
    let sp = data.checked_sub(words.len() * 8).ok_or_else(|| Error::new(Errno::E2BIG))? & !15;
    for (slot, value) in stack[sp..].chunks_exact_mut(8).zip(words) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    space.add_area(VmArea::new_with_handler(
        STACK_TOP - USER_STACK_SIZE, USER_STACK_SIZE / PAGE_SIZE - 1, PageFlags::RW,
        Arc::new(AllocationPageFaultHandler),
    ));
    space.map(VmArea::new(top_page, 1, PageFlags::RW))
        .write_bytes(0, stack.as_slice()).map_err(|_| format())?;
    let mut context = UserContext::default();
    context.set_stack_pointer(top_page + sp);
    context.set_instruction_pointer(entry);
    Ok((space, context))
}
