//! Heap allocator implementation

use core::{
    alloc::GlobalAlloc,
    ptr::{null, null_mut},
};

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
    last_canary: *const Canary,
}

unsafe impl Send for BumpAllocator {}

#[repr(C)]
struct Canary {
    canary: u64,
    next: *const Canary,
}

impl BumpAllocator {
    pub const fn new(next: VirtAddr, max: VirtAddr) -> Self {
        Self {
            next,
            max,
            used: 0,
            last_canary: null(),
        }
    }

    fn scan(&self) {
        let mut next_canary = self.last_canary;
        let mut violated_count = 0;
        let mut last_violation_addr = 0;

        while !next_canary.is_null() {
            if unsafe { (*next_canary).canary } != 0xdeadbeef {
                violated_count += 1;
                last_violation_addr = next_canary as u64;
            }

            let next = unsafe { (*next_canary).next };
            assert!(
                next.is_aligned(),
                "Heap canary violated! Next address is not aligned. violated at {:x}, found {:x}",
                next_canary as u64,
                next as u64
            );
            next_canary = next;
        }

        if violated_count > 0 {
            panic!(
                "{} heap canaries violated! Last violated address {:x}",
                violated_count, last_violation_addr
            );
        }
    }
}

unsafe impl GlobalAlloc for Mutex<BumpAllocator> {
    unsafe fn alloc(&self, layout: core::alloc::Layout) -> *mut u8 {
        let size = layout.size();
        let align = layout.align();

        let mut bump = self.lock();
        bump.scan();

        // Minimum alignment of 8
        let Ok(base) = align_up(bump.next.as_u64() as usize, align.max(8)) else {
            return null_mut();
        };

        let Some(canary_base) = base
            .checked_add(size)
            .and_then(|n| align_up(n, align_of::<Canary>()).ok())
        else {
            return null_mut();
        };

        let Some(next) = canary_base.checked_add(size_of::<Canary>()) else {
            return null_mut();
        };

        if next > bump.max.as_u64() as usize {
            return null_mut();
        }

        bump.used += next as u64 - bump.next.as_u64();
        bump.next = VirtAddr::new(next as u64);

        unsafe {
            core::ptr::write_volatile(
                canary_base as *mut _,
                Canary {
                    canary: 0xdeadbeef,
                    next: bump.last_canary,
                },
            )
        };
        bump.last_canary = canary_base as *const _;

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
