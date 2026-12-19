// SPDX-License-Identifier: MPL-2.0

use alloc::sync::Arc;
use ostd::{
    arch::cpu::context::{CpuException, FpuContext, UserContext},
    mm::{CachePolicy, FallibleVmRead, FrameAllocOptions, PAGE_SIZE, PageFlags, PageProperty,
         UFrame, VmIo, VmSpace, VmWriter},
    task::disable_preempt,
    user::{ReturnReason, UserContextApi, UserMode},
};

const STACK: usize = 0x3fff_e000;
const FIRST_USER_PAGE: usize = 0x1_0000;
const MAX_IMAGE: usize = 256 * 1024;
const READ: usize = 4;
const WRITE: usize = 2;
const EXEC: usize = 1;

pub(crate) const PROBE: &[u8] = include_bytes!("../.build/user-probe.elf");
pub(crate) const FAULT_PROBE: &[u8] = include_bytes!("../.build/fault-probe.elf");

#[derive(Debug)]
pub(crate) enum LoadError {
    Format,
    Unsupported,
    TlsSegment,
    ImageLimit,
    Range,
    Memory,
}

#[derive(Debug)]
pub(crate) enum Stop {
    Exit(usize),
    LoadPageFault(usize),
    Fault,
    Budget,
    Checkpoint(usize),
}

pub(crate) struct Image {
    space: Arc<VmSpace>,
    mode: UserMode,
    fpu: FpuContext,
}

struct Elf<'a> {
    bytes: &'a [u8],
    entry: usize,
    table: usize,
    count: usize,
}

struct LoadSegment {
    offset: usize,
    start: usize,
    end: usize,
    files: usize,
    flags: usize,
}

fn field<const N: usize>(bytes: &[u8], at: usize) -> Result<[u8; N], LoadError> {
    let end = at.checked_add(N).ok_or(LoadError::Range)?;
    bytes.get(at..end).ok_or(LoadError::Format)?.try_into().map_err(|_| LoadError::Format)
}

fn word(bytes: &[u8], at: usize) -> Result<usize, LoadError> {
    Ok(u64::from_le_bytes(field(bytes, at)?) as usize)
}

impl<'a> Elf<'a> {
    fn parse(bytes: &'a [u8]) -> Result<Self, LoadError> {
        if bytes.get(..7) != Some(b"\x7fELF\x02\x01\x01") {
            return Err(LoadError::Format);
        }
        if u16::from_le_bytes(field(bytes, 16)?) != 2
            || u16::from_le_bytes(field(bytes, 18)?) != 243
            || u32::from_le_bytes(field(bytes, 20)?) != 1
            || u16::from_le_bytes(field(bytes, 52)?) != 64
            || u16::from_le_bytes(field(bytes, 54)?) != 56
        {
            return Err(LoadError::Unsupported);
        }
        let count = u16::from_le_bytes(field(bytes, 56)?) as usize;
        let table = word(bytes, 32)?;
        if !(1..=16).contains(&count) || table < 64
            || table.checked_add(count * 56).is_none_or(|end| end > bytes.len())
        {
            return Err(LoadError::Range);
        }
        Ok(Self { bytes, count, table, entry: word(bytes, 24)? })
    }

    fn segment(&self, index: usize) -> Result<Option<LoadSegment>, LoadError> {
        let header = &self.bytes[self.table + index * 56..][..56];
        let kind = u32::from_le_bytes(field(header, 0)?);
        if kind == 7 {
            return Err(LoadError::TlsSegment);
        }
        if matches!(kind, 2 | 3) {
            return Err(LoadError::Unsupported);
        }
        if kind != 1 {
            return Ok(None);
        }
        let flags = u32::from_le_bytes(field(header, 4)?) as usize;
        let offset = word(header, 8)?;
        let start = word(header, 16)?;
        let files = word(header, 32)?;
        let mem = word(header, 40)?;
        let alignment = word(header, 48)?;
        let end = start.checked_add(mem).ok_or(LoadError::Range)?;
        if flags & !7 != 0 || flags & READ == 0 || flags & (WRITE | EXEC) == WRITE | EXEC
            || start < FIRST_USER_PAGE || end > STACK - PAGE_SIZE || mem == 0 || mem > MAX_IMAGE
            || files > mem || offset.checked_add(files).is_none_or(|last| last > self.bytes.len())
            || start % PAGE_SIZE != offset % PAGE_SIZE
            || alignment > 1 && (!alignment.is_power_of_two() || start % alignment != offset % alignment)
        {
            return Err(LoadError::Range);
        }
        Ok(Some(LoadSegment { offset, start, end, files, flags }))
    }
}

fn map_page(
    space: &VmSpace, address: usize, flags: PageFlags, offset: usize, contents: &[u8],
) -> Result<(), LoadError> {
    let frame = FrameAllocOptions::new().alloc_frame().map_err(|_| LoadError::Memory)?;
    frame.write_bytes(offset, contents).map_err(|_| LoadError::Memory)?;
    map_frame(space, address, flags, frame.into())
}

fn map_frame(space: &VmSpace, address: usize, flags: PageFlags, frame: UFrame) -> Result<(), LoadError> {
    let guard = disable_preempt();
    let mut cursor = space.cursor_mut(&guard, &(address..address + PAGE_SIZE))
        .map_err(|_| LoadError::Range)?;
    cursor.map(frame, PageProperty::new_user(flags, CachePolicy::Writeback));
    Ok(())
}

pub(crate) fn load(bytes: &[u8], index: u32) -> Result<Image, LoadError> {
    if index > 1 {
        return Err(LoadError::Range);
    }
    let mode = if index == 0 { b"0".as_slice() } else { b"1".as_slice() };
    load_args(bytes, &[b"probe", mode], &[b"OSTD_PROBE=1"])
}

pub(crate) fn load_args(bytes: &[u8], args: &[&[u8]], env: &[&[u8]]) -> Result<Image, LoadError> {
    let elf = Elf::parse(bytes)?;
    // Inspect the real program-header table before allocating any pages.
    for index in 0..elf.count {
        if elf.bytes[elf.table + index * 56..][..4] == 7u32.to_le_bytes() {
            return Err(LoadError::TlsSegment);
        }
    }
    if bytes.len() > MAX_IMAGE {
        return Err(LoadError::ImageLimit);
    }
    let space = Arc::new(VmSpace::new());
    let mut areas = alloc::vec::Vec::new();
    let mut phdr = None;
    let mut executable = false;
    let mut mapped = 0;
    for region in 0..elf.count {
        let Some(segment) = elf.segment(region)? else { continue };
        let first = segment.start & !(PAGE_SIZE - 1);
        let last = segment.end.next_multiple_of(PAGE_SIZE);
        mapped += last - first;
        if mapped > MAX_IMAGE || areas.iter().any(|&(a, b)| a < last && first < b) {
            return Err(LoadError::Range);
        }
        areas.push((first, last));
        let mut permissions = PageFlags::R;
        if segment.flags & WRITE != 0 {
            permissions |= PageFlags::W;
        }
        if segment.flags & EXEC != 0 {
            permissions |= PageFlags::X;
            executable |= (segment.start..segment.end).contains(&elf.entry);
        }
        if segment.offset <= elf.table && elf.table + elf.count * 56 <= segment.offset + segment.files {
            phdr = Some(segment.start + elf.table - segment.offset);
        }
        let file_end = segment.start + segment.files;
        for page in (first..last).step_by(PAGE_SIZE) {
            let begin = page.max(segment.start);
            let end = (page + PAGE_SIZE).min(file_end);
            let (data_offset, data) = if begin < end {
                let offset = segment.offset + begin - segment.start;
                (begin - page, &bytes[offset..offset + end - begin])
            } else {
                (0, &bytes[..0])
            };
            map_page(&space, page, permissions, data_offset, data)?;
        }
    }
    if !executable || elf.entry % 2 != 0 {
        return Err(LoadError::Format);
    }
    let phdr = phdr.ok_or(LoadError::Format)?;

    let mut stack = alloc::boxed::Box::new([0u8; PAGE_SIZE]);
    let mut data = PAGE_SIZE;
    let mut pointers = alloc::vec![args.len()];
    for list in [args, env] {
        for string in list {
            if string.contains(&0) {
                return Err(LoadError::Format);
            }
            data = data.checked_sub(string.len() + 1).ok_or(LoadError::Range)?;
            stack[data..data + string.len()].copy_from_slice(string);
            pointers.push(STACK + data);
        }
        pointers.push(0);
    }
    pointers.extend([3, phdr, 4, 56, 5, elf.count, 6, PAGE_SIZE, 9, elf.entry, 0, 0]);
    let sp = data.checked_sub(pointers.len() * 8).ok_or(LoadError::Range)? & !15;
    for (slot, value) in stack[sp..].chunks_exact_mut(8).zip(pointers) {
        slot.copy_from_slice(&value.to_le_bytes());
    }
    map_page(&space, STACK, PageFlags::R | PageFlags::W, 0, stack.as_slice())?;
    let mut context = UserContext::default();
    context.set_instruction_pointer(elf.entry);
    context.set_stack_pointer(STACK + sp);
    Ok(Image { space, mode: UserMode::new(context), fpu: FpuContext::new() })
}

pub(crate) fn read_user(space: &VmSpace, address: usize, bytes: &mut [u8]) -> bool {
    let Ok(mut reader) = space.reader(address, bytes.len()) else { return false };
    reader.read_fallible(&mut VmWriter::from(bytes)).is_ok()
}

impl Image {
    pub(crate) fn run(mut self) -> Stop {
        self.run_until_event(false)
    }

    fn run_until_event(&mut self, diagnostic: bool) -> Stop {
        self.space.activate();
        for _ in 0..64 {
            self.fpu.load();
            let event = self.mode.execute(&ostd::user::DummyUserHooks);
            self.fpu.save();
            let regs = self.mode.context_mut();
            match event {
                ReturnReason::UserSyscall => {
                    let result = match regs.a7() {
                        64 => write(self.space.as_ref(), regs.a0(), regs.a1(), regs.a2()),
                        93 | 94 => return Stop::Exit(regs.a0() & 255),
                        0x7f00 if diagnostic => return Stop::Checkpoint(regs.a0()),
                        number => crate::abi::dispatch(crate::abi::Call {
                            number,
                            args: [regs.a0(), regs.a1(), regs.a2(), regs.a3(), regs.a4(), regs.a5()],
                            space: &self.space,
                        }),
                    };
                    regs.set_a0(result as usize);
                }
                ReturnReason::UserException => {
                    let exception = regs.take_exception().expect("user exception information");
                    return match exception {
                        CpuException::LoadPageFault(addr) => Stop::LoadPageFault(addr),
                        another => {
                            ostd::early_println!("FINAL user-fault {:?}", another);
                            Stop::Fault
                        }
                    };
                }
                ReturnReason::KernelEvent => return Stop::Budget,
            }
        }
        Stop::Budget
    }
}

fn write(space: &VmSpace, fd: usize, address: usize, len: usize) -> isize {
    if fd != 1 && fd != 2 {
        return -9; // EBADF
    }
    if len == 0 {
        return 0;
    }
    let mut buffer = [0u8; 256];
    let count = len.min(buffer.len());
    if !read_user(space, address, &mut buffer[..count]) {
        return -14; // EFAULT
    }
    // The educational console emits only ASCII and LF to keep host logs inert.
    for byte in &buffer[..count] {
        let ch = if byte.is_ascii_graphic() || *byte == b' ' || *byte == b'\n' {
            *byte as char
        } else {
            '?'
        };
        ostd::early_print!("{}", ch);
    }
    count as isize
}

pub(crate) const TLB_ADDRESS: usize = 0x40000;

pub(crate) fn map_tlb_page(space: &VmSpace, marker: u8) {
    map_page(space, TLB_ADDRESS, PageFlags::R, 0, &[marker]).expect("scratch TLB page");
}

pub(crate) fn unmap_tlb_page(space: &VmSpace) {
    let guard = disable_preempt();
    let mut cursor = space.cursor_mut(&guard, &(TLB_ADDRESS..TLB_ADDRESS + PAGE_SIZE)).unwrap();
    assert_eq!(cursor.unmap(PAGE_SIZE), 1);
    cursor.flusher().sync_tlb_flush();
}

const ISOLATION: &[u8] = include_bytes!("../.build/isolation-probe.elf");
const SAME_VA: usize = 0x80000;
const A_ONLY: usize = 0x90000;

pub(crate) fn isolation_probe() {
    let mut a = load(ISOLATION, 0).expect("isolation ELF A");
    let mut b = load(ISOLATION, 1).expect("isolation ELF B");
    let rw = PageFlags::R | PageFlags::W;
    let a_frame: UFrame = FrameAllocOptions::new().alloc_frame().unwrap().into();
    let b_frame: UFrame = FrameAllocOptions::new().alloc_frame().unwrap().into();
    map_frame(&a.space, SAME_VA, rw, a_frame).unwrap();
    map_frame(&b.space, SAME_VA, rw, b_frame).unwrap();
    map_page(&a.space, A_ONLY, PageFlags::R, 0, &[0x41]).unwrap();
    let mut a_sum = 0;
    let mut b_sum = 0;
    for round in 1..=6 {
        a_sum += isolation_step(&mut a, round, 0x100 + round);
        if round <= 3 {
            b_sum += isolation_step(&mut b, round, 0x200 + round);
        }
        if round == 3 {
            let fault = b.run_until_event(true);
            assert!(matches!(fault, Stop::LoadPageFault(A_ONLY)), "wrong private-access outcome: {fault:?}");
            assert!(read_word(&b.space, A_ONLY).is_none());
        }
    }
    assert!(matches!(a.run_until_event(true), Stop::Exit(42)));
    assert_eq!(read_word(&a.space, A_ONLY), Some(0x41));
    ostd::early_println!("FINAL isolation va={:x} private_fault={:x} a_rounds=6 b_rounds=3 a_sum={} b_sum={} survivor=42",
        SAME_VA, A_ONLY, a_sum, b_sum);
}

fn read_word(space: &VmSpace, address: usize) -> Option<usize> {
    let mut bytes = [0; 8];
    read_user(space, address, &mut bytes).then(|| usize::from_le_bytes(bytes))
}

fn isolation_step(image: &mut Image, round: usize, marker: usize) -> usize {
    let state = image.run_until_event(true);
    assert!(matches!(state, Stop::Checkpoint(value) if value == marker),
        "private marker changed at round {round}: {state:?}");
    assert_eq!(read_word(&image.space, SAME_VA), Some(marker));
    marker
}
