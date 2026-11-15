//! Physical memory management

use core::{
    fmt::{Display, Formatter},
    mem::zeroed,
    ptr::slice_from_raw_parts_mut,
};

use benchix_tracing::TraceType;
use bootloader_api::info::{MemoryRegionKind, MemoryRegions};
use x86_64::{
    PhysAddr, VirtAddr,
    structures::paging::{FrameAllocator, FrameDeallocator, PhysFrame, Size4KiB},
};

use crate::console::trace;

#[derive(Debug)]
pub struct PhysicalMemoryManager<'a> {
    bitmap: &'a mut [u64], // 0 for free, 1 for used
    physical_offset: VirtAddr,
}

impl Display for PhysicalMemoryManager<'_> {
    fn fmt(&self, f: &mut Formatter<'_>) -> core::fmt::Result {
        writeln!(f, "Physical address: {:?}", self.physical_offset)?;
        writeln!(f)?;

        writeln!(
            f,
            "Bitmap physical address: base {:?} size {:?}",
            (self.bitmap.as_ptr() as u64) - self.physical_offset.as_u64(),
            self.bitmap.len()
        )?;
        for (index, value) in self.bitmap.iter().enumerate() {
            if *value > 0 {
                writeln!(f, "{:0>16x}: {:x}", index * 4096 * 64, value)?;
            }
        }

        Ok(())
    }
}

impl PhysicalMemoryManager<'_> {
    fn set_frame(&mut self, frame: PhysFrame) {
        self.bitmap[frame.start_address().as_u64() as usize / (4096 * 64)] |=
            1 << ((frame.start_address().as_u64() / 4096) % 64);
    }

    fn clear_frame(&mut self, frame: PhysFrame) {
        self.bitmap[frame.start_address().as_u64() as usize / (4096 * 64)] &=
            !(1 << ((frame.start_address().as_u64() / 4096) % 64));
    }

    pub fn new(memory_regions: &'static MemoryRegions, physical_offset: VirtAddr) -> Self {
        let highest_address = memory_regions
            .iter()
            .map(|region| region.end)
            .max()
            .unwrap();

        let region_size: usize = highest_address.div_ceil(4096 * 8) as usize;

        let bitmap_region = memory_regions
            .iter()
            .filter(|region| region.kind == MemoryRegionKind::Usable)
            .find(|region| region.end - region.start >= region_size as u64)
            .unwrap();

        let bitmap = slice_from_raw_parts_mut(
            (physical_offset.as_u64() + bitmap_region.start) as *mut u64,
            region_size / 8,
        );

        let bitmap = unsafe { &mut *bitmap };

        for mem in &mut *bitmap {
            *mem = unsafe { zeroed::<u64>() };
        }

        let mut pmm = PhysicalMemoryManager {
            bitmap,
            physical_offset,
        };

        trace(TraceType::MarkPhysRange(
            bitmap_region.start,
            bitmap_region.end,
        ));

        let bitmap_range = PhysFrame::range_inclusive(
            PhysFrame::containing_address(PhysAddr::new(bitmap_region.start)),
            PhysFrame::containing_address(PhysAddr::new(bitmap_region.end - 1)), // End address is exclusive
        );

        for frame in bitmap_range {
            pmm.set_frame(frame);
        }

        for region in memory_regions
            .iter()
            .filter(|region| region.kind != MemoryRegionKind::Usable)
        {
            trace(TraceType::MarkUnusableRange(region.start, region.end));
            let frame_range = PhysFrame::range_inclusive(
                PhysFrame::containing_address(PhysAddr::new(region.start)),
                PhysFrame::containing_address(PhysAddr::new(region.end - 1)), // End address is exclusive
            );

            for frame in frame_range {
                pmm.set_frame(frame);
            }
        }

        pmm
    }
}

unsafe impl FrameAllocator<Size4KiB> for PhysicalMemoryManager<'_> {
    fn allocate_frame(&mut self) -> Option<PhysFrame<Size4KiB>> {
        for (idx, entry) in self.bitmap.iter().enumerate() {
            if *entry != u64::MAX {
                let frame = PhysFrame::containing_address(PhysAddr::new(
                    (idx as u64 * 64 + u64::from(entry.trailing_ones())) * 4096,
                ));

                self.set_frame(frame);

                trace(TraceType::FrameAllocate(frame.start_address().as_u64()));
                return Some(frame);
            }
        }

        None
    }
}

impl FrameDeallocator<Size4KiB> for PhysicalMemoryManager<'_> {
    unsafe fn deallocate_frame(&mut self, frame: PhysFrame<Size4KiB>) {
        trace(TraceType::FrameDeallocate(frame.start_address().as_u64()));
        self.clear_frame(frame);
    }
}
