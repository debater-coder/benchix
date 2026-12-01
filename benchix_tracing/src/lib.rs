#![no_std]
#![warn(clippy::all, clippy::pedantic)]

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, Eq, PartialEq, Clone, Copy)]
pub struct ThreadInfo<'a> {
    pub kstack: u64,
    pub process: Option<u32>,
    pub tid: u32,
    pub name: Option<&'a str>,
    pub cr3_frame: Option<u64>,
    pub fs_base: u64,
}

#[derive(Serialize, Deserialize, Debug, Eq, PartialEq, Clone, Copy)]
pub struct TraceEvent<'a> {
    pub calling_address: u64,
    #[serde(borrow)]
    pub trace_type: TraceType<'a>,
    /// From `rdtsc`. Implementations need not insert memory barriers before this, it is only an approximate measure
    pub timestamp: u64,
}

#[derive(Serialize, Deserialize, Debug, Eq, PartialEq, Clone, Copy)]
pub enum LockStatus {
    Waiting,
    Acquired,
    Released,
    ForceReleased,
}

#[derive(Serialize, Deserialize, Debug, Eq, PartialEq, Clone, Copy)]
pub enum TraceType<'a> {
    SyscallBegin { syscall: u64 },
    SyscallEnd { syscall: u64 },
    FrameAllocate(u64),
    MarkHighestAddress(u64),
    MarkUsedForBitmap(u64, u64),
    MarkUsableRange(u64, u64),
    FrameDeallocate(u64),
    HeapAllocate { base: u64, len: u64, align: u64 },
    HeapDeallocate { base: u64, len: u64 },
    ReportHeapUsage(u64),
    ReportPhysMemUsage(u64),
    ContextSwitch(Option<ThreadInfo<'a>>),
    Lock { tag: &'a str, status: LockStatus },
    Msg(&'a str),
}

pub const MAX_MSG_SIZE: usize = 4 * 1024;
