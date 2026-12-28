use alloc::{collections::linked_list::LinkedList, sync::Arc};
use ostd::mm::{PAGE_SIZE, PageFlags, Vaddr};
use riscv::register::scause::Exception;

use crate::{
    mm::{
        VmMapping,
        fault::{DefaultPageFaultHandler, PageFaultContext, PageFaultHandler},
    },
    process::Process,
};

/// Represents a continuous virtual memory area, which consists of multiple mappings.
#[derive(Debug)]
pub struct VmArea {
    base_vaddr: Vaddr,
    /// Mapping page count with PAGE_SIZE as unit.
    pages: usize,
    perms: PageFlags,
    mappings: LinkedList<VmMapping>,
    fault_handler: Arc<dyn PageFaultHandler>,
    /// Base address the fault handler's file offset was computed from.
    /// Preserved when the area is split so file-backed mappings keep the
    /// correct page-to-file offset.
    handler_base: Vaddr,
    /// Whether the pages are shared across fork (MAP_SHARED).
    shared: bool,
}

impl VmArea {
    pub fn new(base_vaddr: Vaddr, pages: usize, perms: PageFlags) -> Self {
        Self {
            base_vaddr,
            pages,
            perms,
            mappings: LinkedList::new(),
            fault_handler: Arc::new(DefaultPageFaultHandler),
            handler_base: base_vaddr,
            shared: false,
        }
    }

    pub fn new_with_handler(
        base_vaddr: Vaddr,
        pages: usize,
        perms: PageFlags,
        fault_handler: Arc<dyn PageFaultHandler>,
    ) -> Self {
        Self {
            base_vaddr,
            pages,
            perms,
            mappings: LinkedList::new(),
            fault_handler,
            handler_base: base_vaddr,
            shared: false,
        }
    }

    pub fn handler_base(&self) -> Vaddr {
        self.handler_base
    }

    pub fn set_shared(&mut self, shared: bool) {
        self.shared = shared;
    }

    pub fn is_shared(&self) -> bool {
        self.shared
    }

    pub fn set_perms(&mut self, perms: PageFlags) {
        self.perms = perms;
    }

    pub fn handle_page_fault(
        &mut self,
        process: &Arc<Process>,
        vaddr: Vaddr,
        fault: Exception,
    ) -> crate::error::Result<()> {
        debug_assert!(
            self.contains_vaddr(vaddr),
            "VmArea does not contain vaddr {:x?}",
            vaddr
        );
        let needed = match fault {
            Exception::StorePageFault => PageFlags::W,
            Exception::LoadPageFault => PageFlags::R,
            _ => PageFlags::X,
        };
        if !self.perms.contains(needed) {
            return Err(crate::error::Error::new(crate::error::Errno::EACCES));
        }
        if self.mappings.iter().any(|p| p.contains_vaddr(vaddr)) {
            // The page is already present but the hardware faulted. This means
            // the access conflicts with the PTE permissions, unless a
            // previously shared page needs to be handled as COW. We never
            // mark COW pages, so report the fault.
            return Err(crate::error::Error::new(crate::error::Errno::EACCES));
        }
        self.fault_handler.handle_page_fault(PageFaultContext::new(
            self.perms,
            &mut self.mappings,
            process,
            vaddr,
            fault,
            self.handler_base,
        ))
    }

    pub fn page_fault_handler(&self) -> &Arc<dyn PageFaultHandler> {
        &self.fault_handler
    }

    pub fn perms(&self) -> PageFlags {
        self.perms
    }

    pub fn add_mapping(&mut self, mapping: VmMapping) {
        self.mappings.push_back(mapping);
    }

    pub fn mappings_mut(&mut self) -> &mut LinkedList<VmMapping> {
        &mut self.mappings
    }

    pub fn mappings(&self) -> &LinkedList<VmMapping> {
        &self.mappings
    }

    pub fn base_vaddr(&self) -> Vaddr {
        self.base_vaddr
    }

    pub fn pages(&self) -> usize {
        self.pages
    }

    pub fn end_vaddr(&self) -> Vaddr {
        self.base_vaddr + self.pages * PAGE_SIZE
    }

    pub fn contains_vaddr(&self, vaddr: Vaddr) -> bool {
        vaddr >= self.base_vaddr && vaddr < self.end_vaddr()
    }

    /// Splits the area at `addr` (must be page-aligned inside the area) and
    /// returns the right-hand part. The left-hand part stays in `self`.
    pub fn split_at(&mut self, addr: Vaddr) -> VmArea {
        debug_assert!(addr > self.base_vaddr && addr < self.end_vaddr());
        debug_assert_eq!(addr % PAGE_SIZE, 0);
        let right_pages = (self.end_vaddr() - addr) / PAGE_SIZE;
        let mut right = VmArea::new_with_handler(
            addr,
            right_pages,
            self.perms,
            self.fault_handler.clone(),
        );
        right.shared = self.shared;
        right.handler_base = self.handler_base;
        self.pages = (addr - self.base_vaddr) / PAGE_SIZE;

        let mut left_mappings = LinkedList::new();
        let old = core::mem::replace(&mut self.mappings, LinkedList::new());
        for mapping in old {
            if mapping.base_vaddr() < addr {
                left_mappings.push_back(mapping);
            } else {
                right.mappings.push_back(mapping);
            }
        }
        self.mappings = left_mappings;
        right
    }
}
