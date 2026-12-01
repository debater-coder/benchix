use std::sync::{Arc, Mutex};

use benchix_tracing::{MAX_MSG_SIZE, TraceEvent, TraceType};
use ouroboros::self_referencing;
use uuid::Uuid;

pub struct Traces {
    pub events: Arc<Mutex<Vec<Arc<TraceOwned>>>>,
}

impl Traces {
    pub fn new() -> Self {
        Self {
            events: Arc::new(Mutex::new(vec![])),
        }
    }
}

#[derive(Debug, Clone, Eq, PartialEq)]
pub struct TraceFilters {
    pub syscall_begin: bool,
    pub syscall_end: bool,
    pub frame_allocate: bool,
    pub frame_deallocate: bool,
    pub mark_used_for_bitmap: bool,
    pub mark_usable_range: bool,
    pub mark_highest_address: bool,
    pub heap_allocate: bool,
    pub heap_deallocate: bool,
    pub report_heap_usage: bool,
    pub report_phys_mem_usage: bool,
    pub context_switch: bool,
    pub lock: bool,
    pub msg: bool,
    pub search: String,
}

impl Default for TraceFilters {
    fn default() -> Self {
        Self {
            syscall_begin: true,
            syscall_end: true,
            frame_allocate: true,
            frame_deallocate: true,
            mark_used_for_bitmap: true,
            mark_usable_range: true,
            mark_highest_address: true,
            heap_allocate: true,
            heap_deallocate: true,
            report_heap_usage: true,
            report_phys_mem_usage: true,
            context_switch: true,
            lock: true,
            msg: true,
            search: String::new(),
        }
    }
}

impl TraceFilters {
    pub fn cleared() -> Self {
        Self {
            syscall_begin: false,
            syscall_end: false,
            frame_allocate: false,
            frame_deallocate: false,
            mark_used_for_bitmap: false,
            mark_usable_range: false,
            mark_highest_address: false,
            heap_allocate: false,
            heap_deallocate: false,
            report_heap_usage: false,
            report_phys_mem_usage: false,
            context_switch: false,
            lock: false,
            msg: false,
            search: String::new(),
        }
    }
    pub fn filter(&self, event: &TraceEvent) -> bool {
        (match event.trace_type {
            TraceType::SyscallBegin { syscall: _ } if self.syscall_begin => true,
            TraceType::SyscallEnd { syscall: _ } if self.syscall_end => true,
            TraceType::FrameAllocate(_) if self.frame_allocate => true,
            TraceType::FrameDeallocate(_) if self.frame_deallocate => true,
            TraceType::MarkUsedForBitmap(_, _) if self.mark_used_for_bitmap => true,
            TraceType::MarkUsableRange(_, _) if self.mark_usable_range => true,
            TraceType::MarkHighestAddress(_) if self.mark_highest_address => true,
            TraceType::HeapAllocate {
                len: _,
                base: _,
                align: _,
            } if self.heap_allocate => true,
            TraceType::HeapDeallocate { base: _, len: _ } if self.heap_deallocate => true,
            TraceType::ReportHeapUsage(_) if self.report_heap_usage => true,
            TraceType::ReportPhysMemUsage(_) if self.report_phys_mem_usage => true,
            TraceType::ContextSwitch(_) if self.context_switch => true,
            TraceType::Lock { status: _, tag: _ } if self.lock => true,
            TraceType::Msg(_) if self.msg => true,
            _ => false,
        }) && format!("{:x?}", event.trace_type)
            .to_lowercase()
            .contains(&self.search.to_lowercase())
    }
}

#[self_referencing(pub_extras)]
pub struct TraceOwned {
    pub id: Uuid,
    pub buf: [u8; MAX_MSG_SIZE],
    #[borrows(buf)]
    #[covariant]
    pub event: TraceEvent<'this>,
}

impl Eq for TraceOwned {}

impl PartialEq for TraceOwned {
    fn eq(&self, other: &Self) -> bool {
        self.borrow_id() == other.borrow_id()
    }
}
