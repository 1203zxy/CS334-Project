pub mod area;
pub mod fault;
pub mod mapping;

use alloc::{collections::linked_list::LinkedList, sync::Arc, vec::Vec};
pub use mapping::VmMapping;
use ostd::{
    mm::{
        CachePolicy, Frame, FrameAllocOptions, MAX_USERSPACE_VADDR, PAGE_SIZE, PageFlags,
        PageProperty, Segment, VmSpace, io::util::HasVmReaderWriter,
    },
    sync::SpinLock,
    task::disable_preempt,
};

use crate::{
    error::{Errno, Error, Result},
    fs::Inode,
    mm::{area::VmArea, fault::PageFaultHandler},
    process::Process,
};

/// Base and limit for anonymous/file mappings created by `mmap`.
pub const MMAP_BASE: usize = 0x3000_0000;
pub const MMAP_LIMIT: usize = 0x3e00_0000;

pub fn page_fault_handler(
    process: &Arc<Process>,
    page_fault_addr: usize,
    fault: riscv::register::scause::Exception,
) -> core::result::Result<(), ()> {
    let memory_space = process.memory_space();

    let mut areas = memory_space.areas.lock();
    for area in areas.iter_mut() {
        if !area.contains_vaddr(page_fault_addr) {
            continue;
        }

        return area
            .handle_page_fault(process, page_fault_addr, fault)
            .map_err(|_| ());
    }

    Err(())
}

pub struct MemorySpace {
    vm_space: Arc<VmSpace>,
    areas: SpinLock<LinkedList<VmArea>>,
}

impl MemorySpace {
    pub fn new() -> Self {
        Self {
            vm_space: Arc::new(VmSpace::new()),
            areas: SpinLock::new(LinkedList::new()),
        }
    }

    /// Add a virtual memory area without initializing the frames.
    pub fn add_area(&self, area: VmArea) {
        self.areas.lock().push_back(area);
    }

    pub fn map(&self, mut area: VmArea) -> Result<Segment<()>> {
        let guard = disable_preempt();

        let mut cursor_mut = self
            .vm_space
            .cursor_mut(
                &guard,
                &(area.base_vaddr()..(area.base_vaddr() + area.pages() * PAGE_SIZE)),
            )
            .map_err(|_| Error::new(Errno::ENOMEM))?;

        let frames = FrameAllocOptions::new()
            .alloc_segment(area.pages())
            .map_err(|_| Error::new(Errno::ENOMEM))?;
        for (i, frame) in frames.clone().into_iter().enumerate() {
            cursor_mut.map(
                frame.clone().into(),
                PageProperty::new_user(area.perms(), CachePolicy::Writeback),
            );

            // Add mapping
            let mapping = VmMapping::new(area.base_vaddr() + i * PAGE_SIZE, area.perms(), frame);
            area.add_mapping(mapping);
        }

        self.areas.lock().push_back(area);

        Ok(frames)
    }

    /// Duplicate self with new physical frames (unless a VMA is shared).
    pub fn duplicate(&self) -> Result<Self> {
        let new_memory_space = MemorySpace::new();
        let guard = disable_preempt();
        let areas = self.areas.lock();
        let mut new_areas = new_memory_space.areas.lock();
        for area in areas.iter() {
            let mut new_area = VmArea::new_with_handler(
                area.base_vaddr(),
                area.pages(),
                area.perms(),
                area.page_fault_handler().clone(),
            );
            new_area.set_shared(area.is_shared());

            for old_mapping in area.mappings() {
                let frame = if area.is_shared() {
                    old_mapping.frame().clone()
                } else {
                    let new_frame = FrameAllocOptions::new()
                        .alloc_frame()
                        .map_err(|_| Error::new(Errno::ENOMEM))?;
                    new_frame
                        .writer()
                        .write(&mut old_mapping.frame().reader());
                    new_frame
                };

                let mut cursor_mut = new_memory_space
                    .vm_space
                    .cursor_mut(
                        &guard,
                        &(old_mapping.base_vaddr()..(old_mapping.base_vaddr() + PAGE_SIZE)),
                    )
                    .map_err(|_| Error::new(Errno::ENOMEM))?;
                cursor_mut.map(
                    frame.clone().into(),
                    PageProperty::new_user(old_mapping.perms(), CachePolicy::Writeback),
                );

                let mapping =
                    VmMapping::new(old_mapping.base_vaddr(), old_mapping.perms(), frame);
                new_area.add_mapping(mapping);
            }

            new_areas.push_back(new_area);
        }
        drop(new_areas);
        Ok(new_memory_space)
    }

    pub fn vm_space(&self) -> &Arc<VmSpace> {
        &self.vm_space
    }

    fn find_free(areas: &LinkedList<VmArea>, hint: usize, length: usize) -> Result<usize> {
        // Honor a free hint anywhere in user space (the dynamic loader relies
        // on hints), but fall back to our mmap window when it is taken.
        if hint != 0
            && hint % PAGE_SIZE == 0
            && hint >= PAGE_SIZE
            && hint < MMAP_LIMIT
            && hint
                .checked_add(length)
                .is_some_and(|end| end <= MMAP_LIMIT)
            && !areas
                .iter()
                .any(|area| area.base_vaddr() < hint + length && hint < area.end_vaddr())
        {
            return Ok(hint);
        }
        let mut start = MMAP_BASE;
        loop {
            let end = start
                .checked_add(length)
                .filter(|end| *end <= MMAP_LIMIT)
                .ok_or_else(|| Error::new(Errno::ENOMEM))?;
            let overlap = areas
                .iter()
                .filter(|area| area.base_vaddr() < end && start < area.end_vaddr())
                .map(|area| area.end_vaddr())
                .max();
            match overlap {
                None => return Ok(start),
                Some(next) => {
                    if next <= start {
                        return Err(Error::new(Errno::ENOMEM));
                    }
                    start = next;
                }
            }
        }
    }

    fn place_area(
        &self,
        hint: usize,
        length: usize,
        perms: PageFlags,
        handler: Arc<dyn fault::PageFaultHandler>,
        shared: bool,
        fixed: bool,
    ) -> Result<(usize, VmArea)> {
        if fixed {
            let end = hint
                .checked_add(length)
                .filter(|end| hint != 0 && *end <= MAX_USERSPACE_VADDR)
                .ok_or_else(|| Error::new(Errno::EINVAL))?;
            let _ = end;
            if hint % PAGE_SIZE != 0 || length % PAGE_SIZE != 0 {
                return Err(Error::new(Errno::EINVAL));
            }
            // MAP_FIXED replaces whatever was mapped there.
            self.unmap(hint, length)?;
        }
        let areas = self.areas.lock();
        let start = if fixed {
            hint
        } else {
            Self::find_free(&areas, hint, length)?
        };
        drop(areas);
        let mut area =
            VmArea::new_with_handler(start, length / PAGE_SIZE, perms, handler);
        area.set_shared(shared);
        Ok((start, area))
    }

    fn allocate_area(
        &self,
        hint: usize,
        length: usize,
        perms: PageFlags,
        handler: Arc<dyn fault::PageFaultHandler>,
        shared: bool,
        fixed: bool,
    ) -> Result<usize> {
        let (start, area) = self.place_area(hint, length, perms, handler, shared, fixed)?;
        self.areas.lock().push_back(area);
        Ok(start)
    }

    pub fn anonymous(&self, hint: usize, length: usize, perms: PageFlags) -> Result<usize> {
        self.anonymous_shared(hint, length, perms, false)
    }

    pub fn anonymous_shared(
        &self,
        hint: usize,
        length: usize,
        perms: PageFlags,
        shared: bool,
    ) -> Result<usize> {
        self.anonymous_at(hint, length, perms, shared, false)
    }

    pub fn anonymous_at(
        &self,
        hint: usize,
        length: usize,
        perms: PageFlags,
        shared: bool,
        fixed: bool,
    ) -> Result<usize> {
        self.allocate_area(
            hint,
            length,
            perms,
            Arc::new(fault::AllocationPageFaultHandler),
            shared,
            fixed,
        )
    }

    pub fn map_file(
        &self,
        hint: usize,
        length: usize,
        perms: PageFlags,
        inode: Arc<dyn Inode>,
        file_offset: usize,
        shared: bool,
    ) -> Result<usize> {
        self.map_file_at(hint, length, perms, inode, file_offset, shared, false)
    }

    pub fn map_file_at(
        &self,
        hint: usize,
        length: usize,
        perms: PageFlags,
        inode: Arc<dyn Inode>,
        file_offset: usize,
        shared: bool,
        fixed: bool,
    ) -> Result<usize> {
        let handler: Arc<dyn fault::PageFaultHandler> = Arc::new(fault::FilePageFaultHandler {
            inode: inode.clone(),
            file_offset,
            shared,
        });
        let (start, mut area) = self.place_area(hint, length, perms, handler, shared, fixed)?;
        let pages = length / PAGE_SIZE;

        // Populate file-backed mappings eagerly in syscall context. File I/O may
        // block (yield) on the block device, which is not allowed inside a page
        // fault handler running in atomic mode.
        let frames = FrameAllocOptions::new()
            .alloc_segment(pages)
            .map_err(|_| Error::new(Errno::ENOMEM))?;
        let file_size = inode.size()?;
        for (i, frame) in frames.clone().into_iter().enumerate() {
            let offset = file_offset
                .checked_add(i * PAGE_SIZE)
                .ok_or_else(|| Error::new(Errno::EINVAL))?;
            if offset >= file_size {
                continue;
            }
            let mut writer = frame.writer();
            inode.read_at(offset, writer.to_fallible())?;
        }

        let guard = disable_preempt();
        let mut cursor_mut = self
            .vm_space
            .cursor_mut(&guard, &(start..(start + length)))
            .map_err(|_| Error::new(Errno::ENOMEM))?;
        for (i, frame) in frames.clone().into_iter().enumerate() {
            cursor_mut.map(
                frame.clone().into(),
                PageProperty::new_user(area.perms(), CachePolicy::Writeback),
            );
            area.add_mapping(VmMapping::new(start + i * PAGE_SIZE, area.perms(), frame));
        }
        drop(cursor_mut);
        drop(guard);
        self.areas.lock().push_back(area);
        Ok(start)
    }

    /// Removes a range of virtual mappings. Pages are unmapped from the page
    /// table immediately; unmapped mappings are dropped.
    pub fn unmap(&self, start: usize, length: usize) -> Result<()> {
        if length == 0 || start % PAGE_SIZE != 0 || length % PAGE_SIZE != 0 {
            return Err(Error::new(Errno::EINVAL));
        }
        let end = start
            .checked_add(length)
            .filter(|end| *end <= MAX_USERSPACE_VADDR)
            .ok_or_else(|| Error::new(Errno::EINVAL))?;
        let guard = disable_preempt();
        let mut areas = self.areas.lock();
        let old = core::mem::replace(&mut *areas, LinkedList::new());
        let mut kept = LinkedList::new();
        // Shared file mappings must be written back after leaving the
        // spin-locked, preemption-disabled section: ext4 writeback can block
        // and yield, which is illegal in atomic context.
        let mut writebacks: Vec<(Arc<dyn PageFaultHandler>, usize, Frame<()>, usize)> = Vec::new();
        for mut area in old {
            let a_start = area.base_vaddr();
            let a_end = area.end_vaddr();
            if a_end <= start || end <= a_start {
                kept.push_back(area);
                continue;
            }

            // Collect shared file mappings that are about to disappear.
            for mapping in area.mappings() {
                if mapping.base_vaddr() >= start && mapping.base_vaddr() < end {
                    writebacks.push((
                        area.page_fault_handler().clone(),
                        mapping.base_vaddr(),
                        mapping.frame().clone(),
                        area.handler_base(),
                    ));
                }
            }

            let unmap_start = start.max(a_start);
            let unmap_end = end.min(a_end);
            for mapping in area.mappings() {
                let page = mapping.base_vaddr();
                if unmap_start <= page && page < unmap_end {
                    let mut cursor = self
                        .vm_space
                        .cursor_mut(&guard, &(page..page + PAGE_SIZE))
                        .map_err(|_| Error::new(Errno::EINVAL))?;
                    cursor.unmap(PAGE_SIZE);
                }
            }

            if start <= a_start && end >= a_end {
                // Whole area removed.
            } else if start <= a_start {
                // Trim the left part; the right part survives.
                let right = area.split_at(end);
                kept.push_back(right);
            } else if end >= a_end {
                // Trim the right part; the left part survives.
                if start < a_end {
                    let _right = area.split_at(start);
                }
                kept.push_back(area);
            } else {
                // The range is strictly inside this area.
                let mut right = area.split_at(start);
                if end < a_end {
                    let far_right = right.split_at(end);
                    kept.push_back(far_right);
                }
                kept.push_back(area);
            }
        }
        *areas = kept;
        drop(areas);
        drop(guard);
        for (handler, vaddr, frame, base) in writebacks {
            handler.writeback(vaddr, &frame, base);
        }
        Ok(())
    }

    pub fn protect(&self, start: usize, length: usize, perms: PageFlags) -> Result<()> {
        if length == 0 || start % PAGE_SIZE != 0 || length % PAGE_SIZE != 0 {
            return Err(Error::new(Errno::EINVAL));
        }
        let end = start
            .checked_add(length)
            .filter(|end| *end <= MAX_USERSPACE_VADDR)
            .ok_or_else(|| Error::new(Errno::EINVAL))?;
        let guard = disable_preempt();
        let mut areas = self.areas.lock();

        // Make sure the whole range is backed by at least one VMA.
        let mut covered = start;
        loop {
            let next = areas
                .iter()
                .filter(|area| area.base_vaddr() <= covered && covered < area.end_vaddr())
                .map(|area| area.end_vaddr())
                .max();
            match next {
                Some(n) if n > covered => {
                    covered = n.min(end);
                    if covered == end {
                        break;
                    }
                }
                _ => return Err(Error::new(Errno::ENOMEM)),
            }
        }

        // Split VMAs at the boundaries of the range.
        let old = core::mem::replace(&mut *areas, LinkedList::new());
        for mut area in old {
            if area.end_vaddr() <= start || end <= area.base_vaddr() {
                areas.push_back(area);
                continue;
            }
            if area.base_vaddr() < start {
                let right = area.split_at(start);
                areas.push_back(area);
                area = right;
            }
            if area.end_vaddr() > end {
                let right = area.split_at(end);
                areas.push_back(area);
                areas.push_back(right);
            } else {
                areas.push_back(area);
            }
        }

        {
            let mut cursor = self
                .vm_space
                .cursor_mut(&guard, &(start..end))
                .map_err(|_| Error::new(Errno::EINVAL))?;
            let mut address = start;
            while address < end {
                let Some(range) = cursor.protect_next(end - address, |flags, _| {
                    flags.remove(PageFlags::RW | PageFlags::X);
                    flags.insert(perms);
                }) else {
                    break;
                };
                cursor
                    .flusher()
                    .issue_tlb_flush(ostd::mm::tlb::TlbFlushOp::for_range(range.clone()));
                address = range.end;
            }
            cursor.flusher().dispatch_tlb_flush();
            cursor.flusher().sync_tlb_flush();
        }

        for area in areas.iter_mut() {
            if area.base_vaddr() < end && start < area.end_vaddr() {
                area.set_perms(perms);
                for mapping in area.mappings_mut() {
                    if (start..end).contains(&mapping.base_vaddr()) {
                        mapping.set_perms(perms);
                    }
                }
            }
        }
        Ok(())
    }
}

impl Default for MemorySpace {
    fn default() -> Self {
        Self::new()
    }
}
