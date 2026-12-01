mod heap;
mod paging;
pub mod physical;

use core::alloc::{GlobalAlloc, Layout};
use core::slice;

use crate::HEAP_START;
use crate::memory::heap::linked_list::LinkedListAllocator;
use crate::memory::physical::PhysicalMemoryManager;
use crate::sync::{Mutex, MutexTag};
use bootloader_api::info::MemoryRegions;
use x86_64::VirtAddr;
use x86_64::registers::control::Cr3;
use x86_64::structures::paging::{FrameAllocator, Mapper, OffsetPageTable, Page, PageTableFlags};

pub const INITIAL_HEAP_SIZE: u64 = 4 * 1024 * 1024;

#[global_allocator]
static ALLOCATOR: Mutex<LinkedListAllocator> = Mutex::new(
    unsafe { LinkedListAllocator::new() },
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

    unsafe {
        ALLOCATOR.lock().add_free_region(slice::from_raw_parts_mut(
            HEAP_START as usize as *mut u8,
            INITIAL_HEAP_SIZE as usize,
        ));
        {
            ALLOCATOR.alloc(Layout::from_size_align(100, 64).unwrap())
        };
    };

    (mapper, pmm)
}

pub fn init_page_table(physical_offset: u64) -> OffsetPageTable<'static> {
    let physical_offset = VirtAddr::new(physical_offset);

    let (l4_page_table_phys, _) = Cr3::read();

    let l4_page_table_addr = physical_offset + l4_page_table_phys.start_address().as_u64();
    let l4_page_table = l4_page_table_addr.as_mut_ptr();

    unsafe { OffsetPageTable::from_phys_offset(&mut *l4_page_table, physical_offset) }
}
