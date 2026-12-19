pub mod area;
pub mod fault;
pub mod mapping;

use alloc::{collections::linked_list::LinkedList, sync::Arc};
pub use mapping::VmMapping;
use ostd::{
    mm::{
        CachePolicy, FrameAllocOptions, PageFlags, MAX_USERSPACE_VADDR, PAGE_SIZE, PageProperty, Segment,
        VmSpace, io::util::HasVmReaderWriter,
    },
    sync::SpinLock,
    task::disable_preempt,
};

use crate::{mm::area::VmArea, process::Process};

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

    pub fn map(&self, mut area: VmArea) -> Segment<()> {
        let guard = disable_preempt();

        let mut cursor_mut = self
            .vm_space
            .cursor_mut(
                &guard,
                &(area.base_vaddr()..(area.base_vaddr() + area.pages() * PAGE_SIZE)),
            )
            .unwrap();

        let frames = FrameAllocOptions::new()
            .alloc_segment(area.pages())
            .unwrap();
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

        frames
    }

    /// Duplicate self with new phyiscal frames. Also, this will copy the data inside each frame.
    pub fn duplicate(&self) -> Self {
        let new_memory_space = MemorySpace::new();
        let mut new_mappings = new_memory_space.areas.lock();

        let guard = disable_preempt();
        let areas = self.areas.lock();
        for area in areas.iter() {
            let mut new_area = VmArea::new_with_handler(
                area.base_vaddr(),
                area.pages(),
                area.perms(),
                area.page_fault_handler().clone(),
            );

            let old_mappings = area.mappings().iter().map(|mapping| mapping);
            for old_mapping in old_mappings {
                let new_frame = FrameAllocOptions::new().alloc_frame().unwrap();

                // Copy data from old frame to new frame
                new_frame.writer().write(&mut old_mapping.frame().reader());

                let mut cursor_mut = new_memory_space
                    .vm_space
                    .cursor_mut(
                        &guard,
                        &(old_mapping.base_vaddr()..(old_mapping.base_vaddr() + PAGE_SIZE)),
                    )
                    .unwrap();
                // Map new frame
                cursor_mut.map(
                    new_frame.clone().into(),
                    PageProperty::new_user(old_mapping.perms(), CachePolicy::Writeback),
                );

                let mapping = VmMapping::new(old_mapping.base_vaddr(), old_mapping.perms(), new_frame);
                new_area.add_mapping(mapping);
            }

            new_mappings.push_back(new_area);
        }
        drop(new_mappings);
        new_memory_space
    }

    pub fn vm_space(&self) -> &Arc<VmSpace> {
        &self.vm_space
    }

    pub fn anonymous(&self, hint: usize, length: usize, perms: PageFlags) -> crate::error::Result<usize> {
        use crate::error::{Errno, Error};
        let mut areas = self.areas.lock();
        let mut start = if hint == 0 { 0x2000_0000 } else { hint };
        loop {
            let end = start.checked_add(length).filter(|end| *end < 0x3000_0000)
                .ok_or_else(|| Error::new(Errno::ENOMEM))?;
            if let Some(area) = areas.iter().find(|area|
                area.base_vaddr() < end && start < area.base_vaddr() + area.pages() * PAGE_SIZE) {
                start = area.base_vaddr() + area.pages() * PAGE_SIZE;
                continue;
            }
            areas.push_back(VmArea::new_with_handler(start, length / PAGE_SIZE, perms,
                Arc::new(fault::AllocationPageFaultHandler)));
            return Ok(start);
        }
    }

    pub fn protect(&self, start: usize, length: usize, perms: PageFlags) -> crate::error::Result<()> {
        use crate::error::{Errno, Error};
        let end = start.checked_add(length).filter(|end| *end < MAX_USERSPACE_VADDR)
            .ok_or_else(|| Error::new(Errno::EINVAL))?;
        let mut areas = self.areas.lock();
        // Restrict this stage to populated pages. Tracking permissions of
        // unfaulted subranges belongs to the later VMA implementation.
        if !(start..end).step_by(PAGE_SIZE).all(|page| areas.iter().any(|area|
            area.mappings().iter().any(|mapping| mapping.base_vaddr() == page))) {
            return Err(Error::new(Errno::ENOMEM));
        }
        let guard = disable_preempt();
        let mut cursor = self.vm_space.cursor_mut(&guard, &(start..end))
            .map_err(|_| Error::new(Errno::EINVAL))?;
        let mut address = start;
        while let Some(range) = cursor.protect_next(end - address, |flags, _| {
            flags.remove(PageFlags::RW | PageFlags::X);
            flags.insert(perms);
        }) {
            cursor.flusher().issue_tlb_flush(ostd::mm::tlb::TlbFlushOp::for_range(range.clone()));
            address = range.end;
            if address == end { break; }
        }
        cursor.flusher().dispatch_tlb_flush();
        cursor.flusher().sync_tlb_flush();
        drop(cursor);
        for area in areas.iter_mut() {
            for mapping in area.mappings_mut() {
                if (start..end).contains(&mapping.base_vaddr()) {
                    mapping.set_perms(perms);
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
