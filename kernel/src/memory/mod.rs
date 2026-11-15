mod heap;
mod paging;
pub mod physical;

use crate::memory::heap::BumpAllocator;
use crate::memory::physical::PhysicalMemoryManager;
use crate::sync::{Mutex, MutexTag};
use crate::{HEAP_START, IOAPIC_START_VIRT};
use bootloader_api::info::MemoryRegions;
use x86_64::VirtAddr;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{FrameAllocator, Mapper, OffsetPageTable, Page, PageTableFlags};

pub const INITIAL_HEAP_SIZE: u64 = 1024 * 1024;

#[global_allocator]
static ALLOCATOR: Mutex<BumpAllocator> = Mutex::new(
    BumpAllocator::new(
        VirtAddr::new(HEAP_START),
        VirtAddr::new(HEAP_START + INITIAL_HEAP_SIZE),
    ),
    MutexTag::Static(concat!("Global allocator lock", file!(), line!())),
);

/// # Safety
/// Can only be called once. Physical offset must be correct
pub unsafe fn init(
    physical_offset: u64,
    memory_regions: &'static MemoryRegions,
) -> (OffsetPageTable<'static>, PhysicalMemoryManager<'static>) {
    let mut mapper = init_page_table(physical_offset);

    let mut pmm = PhysicalMemoryManager::new(memory_regions, VirtAddr::new(physical_offset));

    let heap_start = VirtAddr::new(HEAP_START);
    let heap_end = heap_start + INITIAL_HEAP_SIZE - 1u64;
    let page_range = Page::range_inclusive(
        Page::containing_address(heap_start),
        Page::containing_address(heap_end),
    );

    for page in page_range {
        let frame = pmm.allocate_frame().expect("Failed to initialise heap");
        let flags = PageTableFlags::PRESENT | PageTableFlags::WRITABLE;
        unsafe {
            mapper
                .map_to(page, frame, flags, &mut pmm)
                .expect("Failed to initialise heap")
                .flush();
        }
    }

    (mapper, pmm)
}

pub fn init_page_table(physical_offset: u64) -> OffsetPageTable<'static> {
    let physical_offset = VirtAddr::new(physical_offset);

    let (l4_page_table_phys, _) = Cr3::read();

    let l4_page_table_addr = physical_offset + l4_page_table_phys.start_address().as_u64();
    let l4_page_table = l4_page_table_addr.as_mut_ptr();

    unsafe { OffsetPageTable::from_phys_offset(&mut *l4_page_table, physical_offset) }
}
