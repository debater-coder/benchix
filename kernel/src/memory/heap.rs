//! Heap allocator implementation

use core::{alloc::GlobalAlloc, ptr::null_mut};

use benchix_tracing::TraceType;
use x86_64::VirtAddr;

use crate::{console::trace, sync::Mutex};

/// Adapted from: <https://os.phil-opp.com/allocator-designs/#implementing-globalalloc>
/// Align the given address `addr` upwards to alignment `align`.
///
/// Requires that `align` is a power of two.
fn align_up(addr: usize, align: usize) -> Result<usize, ()> {
    Ok((addr.checked_add(align - 1).ok_or(())?) & !(align - 1))
}

/// Simple bump allocator, use for debugging
pub struct BumpAllocator {
    pub next: VirtAddr,
    /// Exclusive maximum
    pub max: VirtAddr,
    pub used: u64,
}

impl BumpAllocator {
    pub const fn new(next: VirtAddr, max: VirtAddr) -> Self {
        Self { next, max, used: 0 }
    }
}

unsafe impl GlobalAlloc for Mutex<BumpAllocator> {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        let size = layout.size();
        let align = layout.align();

        let mut bump = self.lock();

        // Minimum alignment of 8
        let Ok(base) = align_up(bump.next.as_u64() as usize, align.max(8)) else {
            return null_mut();
        };

        let Some(next) = base.checked_add(size) else {
            return null_mut();
        };

        if next > bump.max.as_u64() as usize {
            return null_mut();
        }
        bump.used += next as u64 - bump.next.as_u64();
        bump.next = VirtAddr::new(next as u64);

        debug_println!("Heap usage: {}", bump.used);
        trace(TraceType::HeapAllocate {
            len: size as u64,
            base: base as u64,
            align: align as u64,
        });

        base as *mut u8
    }

    unsafe fn dealloc(&self, _ptr: *mut u8, _layout: core::alloc::Layout) {}
}
