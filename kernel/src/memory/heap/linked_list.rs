//! Linked list allocator

use core::{
    alloc::{GlobalAlloc, Layout},
    ptr::{self},
    slice,
};

use benchix_tracing::TraceType::{self, ReportHeapUsage};

use crate::{console::trace, memory::heap::align_up, sync::Mutex};

pub const FREE_NODE_CANARY: u64 = 0xbaadf00d;
pub const BLOCK_START_CANARY: u64 = 0xdeadbeef;
pub const BLOCK_END_CANARY: u64 = 0xdecafbad;

/// Free space node
#[repr(C)]
struct FreeNode {
    canary: u64,
    /// Size of remaining free space after this header
    size: usize,
    /// Next free node, by address
    next: Option<*mut FreeNode>,
}

const _: () = assert!(size_of::<FreeNode>().is_power_of_two());

pub const FREE_NODE_SIZE: usize = size_of::<FreeNode>();
pub const FREE_NODE_ALIGN: usize = align_of::<FreeNode>();

impl FreeNode {
    const fn new(size: usize, next: Option<*mut FreeNode>) -> Self {
        Self {
            size,
            next,
            canary: FREE_NODE_CANARY,
        }
    }

    fn check(&self) {
        let addr = ptr::from_ref(self) as usize;
        assert_eq!(
            self.canary, FREE_NODE_CANARY,
            "Free node canary violation, at 0x{:x}!",
            addr
        );
    }

    fn total_size(&self) -> usize {
        return self.size + FREE_NODE_SIZE;
    }
}

/// Header for redundant error checking on dealloc
#[repr(C)]
struct BlockHeader {
    /// Size excluding header
    size: usize,
    gap: usize,
    canary: u64,
}

impl BlockHeader {
    const fn new(size: usize, gap: usize) -> Self {
        Self {
            size,
            gap,
            canary: BLOCK_START_CANARY,
        }
    }

    fn check(&self, size: usize) {
        let addr = ptr::from_ref(self) as usize;
        assert_eq!(
            self.canary, BLOCK_START_CANARY,
            "Block start canary violation, at 0x{:x}!",
            addr
        );
        assert_eq!(
            self.size, size,
            "Deallocating with wrong size, at 0x{:x}!",
            addr
        );
    }
}

struct BlockFooter {
    canary: u64,
}

impl BlockFooter {
    fn check(&self) {
        let addr = ptr::from_ref(self) as usize;
        assert_eq!(
            self.canary, BLOCK_END_CANARY,
            "Block end canary violation, at 0x{:x}!",
            addr
        );
    }
}
impl Default for BlockFooter {
    fn default() -> Self {
        Self {
            canary: BLOCK_END_CANARY,
        }
    }
}

/// Linked list allocator with coalescing and tracing
pub struct LinkedListAllocator {
    /// Empty initial node
    head: FreeNode,
    /// Total heap usage
    usage: u64,
}

unsafe impl Send for LinkedListAllocator {}

/// Describes a fit within a free region
struct Fit {
    /// Header start address
    header: usize,
    /// Alignment gap from start of region to the header
    gap: usize,
    /// Block start address
    block: usize,
    /// Footer start address
    footer: usize,
    /// End of footer
    footer_end: usize,
    /// Excess in bytes (after the end of the region)
    excess: usize,
}

impl LinkedListAllocator {
    /// Empty heap allocator
    pub const unsafe fn new() -> Self {
        Self {
            head: FreeNode::new(0, None),
            usage: 0,
        }
    }

    /// Add a free node the allocator.
    ///
    /// Panics if region is not at least FREE_NODE_SIZE
    /// and has alignment of FREE_NODE_ALIGN.
    pub unsafe fn add_free_region(&mut self, region: &'static mut [u8]) {
        // TODO: coalescing
        let base = region.as_ptr() as usize;
        assert_eq!(
            align_up(base, FREE_NODE_ALIGN),
            Ok(base),
            "Added region should be aligned to at least FREE_NODE_ALIGN"
        );
        assert!(
            region.len() >= FREE_NODE_SIZE,
            "Added region must be at least FREE_NODE_SIZE"
        );

        let mut current_free = &raw mut self.head;

        // Insert in sorted order so that coalescing works
        while let Some(next) = unsafe { current_free.as_mut().unwrap() }.next
            && (next as usize) < base
        {
            current_free = next;
        }

        let node_ptr = region.as_mut_ptr() as *mut FreeNode;
        unsafe {
            let current_free = current_free.as_mut().unwrap();
            node_ptr.write(FreeNode::new(
                region.len() - FREE_NODE_SIZE,
                current_free.next,
            ));
            current_free.next = Some(node_ptr);
        }
    }

    fn try_fit(free_node: *const FreeNode, layout: Layout) -> Option<Fit> {
        let start = free_node as usize;
        let free_node = unsafe { free_node.as_ref().unwrap() };
        // 1. Must fit block start, layout, and block end
        assert_eq!(
            start,
            align_up(start, align_of::<BlockHeader>())
                .ok()
                .expect("Alignment"),
            "Header should already be aligned"
        );
        let block = align_up(start.checked_add(size_of::<BlockHeader>())?, layout.align()).ok()?;

        let gap = block - (start + size_of::<BlockHeader>()); // Gap between the minimum header and block start address
        // 'Push' the header forward to be as close to the block as possible.
        let header = start + (gap / align_of::<BlockHeader>()) * align_of::<BlockHeader>();

        let footer = align_up(block.checked_add(layout.size())?, align_of::<BlockFooter>()).ok()?;
        let footer_end = footer.checked_add(size_of::<BlockFooter>())?;

        // 2. Excess space must be able to fit a free node
        assert_eq!(
            align_up(footer_end, FREE_NODE_ALIGN).ok()?,
            footer_end,
            "Footer should be aligned to free node"
        );
        let region_end = start + free_node.total_size();
        let Some(excess) = region_end.checked_sub(footer_end) else {
            return None;
        };
        if excess > 0 && excess < FREE_NODE_SIZE {
            // Can't have a nonzero excess that cannot fit a free node
            return None;
        }

        Some(Fit {
            header,
            gap,
            block,
            footer,
            footer_end,
            excess,
        })
    }

    /// Finds the first fitting free region for a layout,
    /// taking into account block header and footer, as well
    /// as needing to mark the remaining region as free (if any).
    ///
    /// Then mark this region as used
    fn alloc_first_fit(&mut self, layout: Layout) -> Option<*mut u8> {
        let mut prev = &mut self.head; // OK to skip because this node is empty

        while let Some(ref mut current) = prev.next {
            let current_ref = unsafe { current.as_ref().unwrap() };
            current_ref.check();
            if let Some(fit) = Self::try_fit(current_ref, layout) {
                // Remove the node from the list
                let next = current_ref.next;
                prev.next = next;
                self.usage += (fit.footer_end - fit.header + fit.gap) as u64;
                trace(ReportHeapUsage(self.usage));

                // Add excess as free node
                if fit.excess > 0 {
                    unsafe {
                        self.add_free_region(slice::from_raw_parts_mut(
                            fit.footer_end as *mut u8,
                            fit.excess,
                        ))
                    };
                }

                // Write header and footer blocks
                unsafe {
                    (fit.header as *mut BlockHeader)
                        .write(BlockHeader::new(layout.size(), fit.gap));
                    (fit.footer as *mut BlockFooter).write(Default::default());
                }

                return Some(fit.block as *mut u8);
            }

            prev = unsafe { current.as_mut().unwrap() };
        }

        None
    }
}

unsafe impl GlobalAlloc for Mutex<LinkedListAllocator> {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let mut allocator = self.lock();
        if let Some(block) = allocator.alloc_first_fit(layout) {
            trace(TraceType::HeapAllocate {
                len: layout.size() as u64,
                base: block as usize as u64,
                align: layout.align() as u64,
            });
            block
        } else {
            ptr::null_mut()
        }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        let base = ptr as usize;

        trace(TraceType::HeapDeallocate {
            len: layout.size() as u64,
            base: base as usize as u64,
        });

        let header_addr = (base - size_of::<BlockHeader>()) & !(align_of::<BlockHeader>() - 1);
        let header = unsafe { (header_addr as *mut BlockHeader).as_mut().unwrap() };
        header.check(layout.size());

        let footer_addr = align_up(
            base.checked_add(layout.size()).expect("overflow"),
            align_of::<BlockFooter>(),
        )
        .expect("align failed");
        let footer = unsafe { (footer_addr as *mut BlockFooter).as_mut().unwrap() };
        footer.check();

        // Poison header and footer canaries so they can't be used again
        header.canary = !header.canary;
        footer.canary = !footer.canary;

        let start = header_addr - header.gap;

        let mut allocator = self.lock();
        let len = footer_addr + size_of::<BlockFooter>() - start;
        allocator.usage -= len as u64;
        trace(ReportHeapUsage(allocator.usage));

        unsafe { allocator.add_free_region(slice::from_raw_parts_mut(start as *mut u8, len)) };
    }
}
