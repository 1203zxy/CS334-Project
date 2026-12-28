use core::fmt::{Debug, Formatter};

use crate::{
    error::{Errno, Error, Result},
    fs::Inode,
    mm::VmMapping,
    process::Process,
};
use align_ext::AlignExt;
use alloc::{collections::linked_list::LinkedList, sync::Arc};
use log::error;
use ostd::{
    irq::disable_local,
    mm::{CachePolicy, Frame, FrameAllocOptions, PAGE_SIZE, PageFlags, PageProperty, Vaddr},
};
use riscv::register::scause::Exception;

pub struct PageFaultContext<'a> {
    pub perms: PageFlags,
    pub mappings: &'a mut LinkedList<VmMapping>,
    pub process: &'a Arc<Process>,
    pub vaddr: Vaddr,
    pub fault: Exception,
    pub area_base: Vaddr,
}

impl PageFaultContext<'_> {
    pub fn new<'a>(
        perms: PageFlags,
        mappings: &'a mut LinkedList<VmMapping>,
        process: &'a Arc<Process>,
        vaddr: Vaddr,
        fault: Exception,
        area_base: Vaddr,
    ) -> PageFaultContext<'a> {
        PageFaultContext {
            perms,
            mappings,
            process,
            vaddr,
            fault,
            area_base,
        }
    }
}

pub trait PageFaultHandler: Send + Sync + Debug {
    fn handle_page_fault<'a>(&self, context: PageFaultContext<'a>) -> Result<()>;

    /// Called before a mapping is removed so that shared file mappings can
    /// write their dirty contents back to the underlying inode.
    fn writeback(&self, _vaddr: Vaddr, _frame: &Frame<()>, _area_base: Vaddr) {}
}

#[derive(Debug)]
pub struct DefaultPageFaultHandler;

impl PageFaultHandler for DefaultPageFaultHandler {
    fn handle_page_fault<'a>(&self, context: PageFaultContext<'a>) -> Result<()> {
        error!(
            "Unhandled page fault at address {:x?}, exception code: {:?}",
            context.vaddr, context.fault
        );
        Err(Error::new(Errno::EACCES))
    }
}

#[derive(Debug)]
pub struct AllocationPageFaultHandler;

impl PageFaultHandler for AllocationPageFaultHandler {
    fn handle_page_fault<'a>(&self, context: PageFaultContext<'a>) -> Result<()> {
        let memory_space = context.process.memory_space();
        let vm_space = memory_space.vm_space();
        let frame = FrameAllocOptions::new()
            .alloc_frame()
            .map_err(|_| Error::new(Errno::ENOMEM))?;
        let align_down_vaddr = context.vaddr.align_down(PAGE_SIZE);

        let guard = disable_local();
        let mut cursor_mut = vm_space
            .cursor_mut(&guard, &(align_down_vaddr..align_down_vaddr + PAGE_SIZE))
            .map_err(|_| Error::new(Errno::ENOMEM))?;
        cursor_mut.map(
            frame.clone().into(),
            PageProperty::new_user(context.perms, CachePolicy::Writeback),
        );

        // Add mapping
        let mapping = VmMapping::new(align_down_vaddr, context.perms, frame);
        context.mappings.push_back(mapping);

        Ok(())
    }
}

pub struct FilePageFaultHandler {
    pub inode: Arc<dyn Inode>,
    /// Offset in the file that corresponds to the first page of the area.
    pub file_offset: usize,
    pub shared: bool,
}

impl Debug for FilePageFaultHandler {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FilePageFaultHandler")
            .field("file_offset", &self.file_offset)
            .field("shared", &self.shared)
            .finish()
    }
}

impl PageFaultHandler for FilePageFaultHandler {
    fn handle_page_fault<'a>(&self, context: PageFaultContext<'a>) -> Result<()> {
        let memory_space = context.process.memory_space();
        let vm_space = memory_space.vm_space();
        let align_down_vaddr = context.vaddr.align_down(PAGE_SIZE);
        let page_index = (align_down_vaddr - context.area_base) / PAGE_SIZE;
        let file_offset = self.file_offset + page_index * PAGE_SIZE;
        let frame = FrameAllocOptions::new()
            .alloc_frame()
            .map_err(|_| Error::new(Errno::ENOMEM))?;
        if file_offset < self.inode.size()? {
            use ostd::mm::io::util::HasVmReaderWriter;
            let mut writer = frame.writer();
            self.inode.read_at(file_offset, writer.to_fallible())?;
        }

        let guard = disable_local();
        let mut cursor_mut = vm_space
            .cursor_mut(&guard, &(align_down_vaddr..align_down_vaddr + PAGE_SIZE))
            .map_err(|_| Error::new(Errno::ENOMEM))?;
        cursor_mut.map(
            frame.clone().into(),
            PageProperty::new_user(context.perms, CachePolicy::Writeback),
        );

        let mapping = VmMapping::new(align_down_vaddr, context.perms, frame);
        context.mappings.push_back(mapping);
        Ok(())
    }

    fn writeback(&self, vaddr: Vaddr, frame: &Frame<()>, area_base: Vaddr) {
        if !self.shared {
            return;
        }
        let page_index = (vaddr - area_base) / PAGE_SIZE;
        let file_offset = self.file_offset + page_index * PAGE_SIZE;
        use ostd::mm::io::util::HasVmReaderWriter;
        let reader = frame.reader();
        if let Err(e) = self.inode.write_at(file_offset, reader.to_fallible()) {
            error!("Failed to write back shared mapping at {:#x}: {:?}", vaddr, e);
        }
    }
}
