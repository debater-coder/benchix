use core::{
    mem::{forget, offset_of},
    sync::atomic::{AtomicU32, Ordering},
};

use crate::sync::{Mutex, OnceLock};
use alloc::{borrow::ToOwned, string::String, sync::Arc, vec, vec::Vec};
use benchix_tracing::{ThreadInfo, TraceType};
use crossbeam_queue::ArrayQueue;
use x86_64::{
    VirtAddr,
    instructions::interrupts::without_interrupts,
    registers::{control::Cr3, model_specific::FsBase},
    structures::paging::PhysFrame,
};

use crate::{console::trace, cpu::PerCpu};

static READY: OnceLock<ArrayQueue<Arc<Mutex<Thread>>>> = OnceLock::new();
static NEXT_TID: AtomicU32 = AtomicU32::new(0);

pub const MAX_WAITING_THREADS: usize = 1024;

/// Used Redox for reference.
/// <https://gitlab.redox-os.org/redox-os/kernel/-/blob/master/src/context/arch/x86_64.rs?ref_type=heads>
///
/// These are all System V ABI callee-saved registers, the rest will be pushed
/// to stack on function call
#[derive(Default, Clone, Debug)]
#[repr(C)]
pub struct Context {
    pub rflags: u64,
    pub rbx: u64,
    pub r12: u64,
    pub r13: u64,
    pub r14: u64,
    pub r15: u64,
    pub rbp: u64,
    pub rsp: u64,
}

impl Context {
    /// Creates a blank context, values will be saved on switch
    pub fn new() -> Self {
        Context::default()
    }
}

pub struct Thread {
    pub context: Context,
    /// Kernel stack
    pub kstack: Vec<u64>,
    /// Parent process (PID reference)
    pub process: Option<u32>,
    /// Thread id
    #[allow(dead_code)]
    pub tid: u32,
    pub name: Option<String>,
    pub cr3_frame: Option<PhysFrame>,
    pub fs_base: VirtAddr,
}

impl core::fmt::Debug for Thread {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Thread")
            .field("name", &self.name.clone().unwrap_or("<no name>".to_owned()))
            .field("context", &format_args!("{:x?}", self.context))
            .field("process", &format_args!("{:?}", self.process))
            .finish_non_exhaustive()
    }
}

impl Thread {
    pub fn from_func(
        func: unsafe extern "sysv64" fn(),
        process: Option<u32>,
        name: Option<String>,
        cr3_frame: Option<PhysFrame>, // No cr3 needed for stack-only threads (eg: idle)
    ) -> Thread {
        let mut thread = Thread {
            context: Context::new(),
            kstack: vec![0; 4 * 4096],
            process,
            tid: NEXT_TID.fetch_add(1, Ordering::Relaxed),
            name,
            cr3_frame,
            fs_base: VirtAddr::zero(),
        };

        thread.set_func(func);
        thread
    }

    pub fn set_func(&mut self, func: unsafe extern "sysv64" fn()) {
        // Put the return address just below the trapframe
        // We do this to avoid this address
        *self.kstack.iter_mut().nth_back(15).unwrap() = func as usize as u64;

        self.context.rsp =
            core::ptr::from_ref::<u64>(self.kstack.iter().nth_back(15).unwrap()) as u64;
    }

    pub fn kstack_addr(&self) -> VirtAddr {
        VirtAddr::from_ptr(self.kstack.as_ptr_range().end)
    }

    pub fn trapframe(&self) -> &[u64; 15] {
        self.kstack.last_chunk::<15>().unwrap()
    }

    pub fn trapframe_mut(&mut self) -> &mut [u64; 15] {
        self.kstack.last_chunk_mut::<15>().unwrap()
    }
}

impl Drop for Thread {
    fn drop(&mut self) {
        debug_println!("Dropping thread, tid {}", self.tid);
    }
}

pub fn init() {
    READY
        .try_init_once(|| ArrayQueue::new(MAX_WAITING_THREADS))
        .expect("scheduler::init should only be called once.");
}

pub fn enqueue(thread: Arc<Mutex<Thread>>) {
    without_interrupts(|| {
        READY
            .get()
            .expect("scheduler::init should have been called")
            .push(thread)
            .expect("Exceeded max threads");
    });
}

/// Taken from redox os, with some modifications
#[unsafe(naked)]
unsafe extern "sysv64" fn switch_to(_prev: &mut Context, _next: &Context) {
    // prev = rdi, next = rsi
    // The next context is a read-only clone, to save us from having to deal with its lock
    core::arch::naked_asm!(
        concat!("
            // Save old registers, and load new ones
            mov [rdi + {off_rbx}], rbx
            mov rbx, [rsi + {off_rbx}]

            mov [rdi + {off_r12}], r12
            mov r12, [rsi + {off_r12}]

            mov [rdi + {off_r13}], r13
            mov r13, [rsi + {off_r13}]

            mov [rdi + {off_r14}], r14
            mov r14, [rsi + {off_r14}]

            mov [rdi + {off_r15}], r15
            mov r15, [rsi + {off_r15}]

            mov [rdi + {off_rbp}], rbp
            mov rbp, [rsi + {off_rbp}]

            mov [rdi + {off_rsp}], rsp
            mov rsp, [rsi + {off_rsp}]

            // push RFLAGS (can only be modified via stack)
            pushfq
            // pop RFLAGS into `self.rflags`
            pop QWORD PTR [rdi + {off_rflags}]

            // push `next.rflags`
            push QWORD PTR [rsi + {off_rflags}]
            // pop into RFLAGS
            popfq

            // When we return, we cannot even guarantee that the return address on the stack, points to
            // the calling function, `context::switch`. Thus, we have to execute this Rust hook by
            // ourselves, which will unlock the contexts before the later switch.

            // Note that switch_finish_hook will be responsible for executing `ret`.
            jmp {switch_hook}
            "),

        off_rflags = const(offset_of!(Context, rflags)),

        off_rbx = const(offset_of!(Context, rbx)),
        off_r12 = const(offset_of!(Context, r12)),
        off_r13 = const(offset_of!(Context, r13)),
        off_r14 = const(offset_of!(Context, r14)),
        off_r15 = const(offset_of!(Context, r15)),
        off_rbp = const(offset_of!(Context, rbp)),
        off_rsp = const(offset_of!(Context, rsp)),

        switch_hook = sym switch_finish_hook,
    );
}

/// Releases locks and sets current thread
unsafe extern "sysv64" fn switch_finish_hook() {
    let cpu = unsafe { PerCpu::get_cpu() };
    if let Some(thread) = cpu.current_thread.as_mut() {
        unsafe { thread.force_unlock() };
    }

    cpu.current_thread = cpu.next_thread.clone();
    cpu.next_thread = None;

    {
        let thread = cpu.current_thread.clone().unwrap();
        let thread = thread.lock();

        // Set the stack used to handle interrupts when they occur in user mode.
        // When such an interrupt occurs the kernel will use our normal kernel stack
        // rather than the user-mode stack.
        unsafe { cpu.set_kstack(thread.kstack_addr()) };

        // Switch the page-table mappings
        if let Some(frame) = thread.cr3_frame {
            unsafe {
                Cr3::write(frame, Cr3::read().1);
            }
        }

        unsafe { FsBase::write(thread.fs_base) };
    }
}

/// Yields to scheduler, but keep current thread in queue.
pub fn yield_and_continue() {
    let cpu = unsafe { PerCpu::get_cpu() };
    if let Some(thread) = unsafe { PerCpu::get_cpu() }.current_thread.as_ref()
        && !Arc::ptr_eq(thread, &cpu.idle_thread)
    // Don't re-enqueue the idle thread
    {
        enqueue(Arc::clone(thread));
    }
    // TODO: this could lead to deadlocks if another CPU executes the scheduler:
    // eg. one CPU acquires thread as prev, the other acquires as next.
    // so it is only safe to requeue in the finish hook
    yield_execution();
}

/// Yields to scheduler to decide what should use CPU time.
///
/// This can be called within an interrupt handler, so all
/// locks within should be IRQ-safe
pub fn yield_execution() {
    without_interrupts(|| {
        let cpu = unsafe { PerCpu::get_cpu() };
        let next_thread = {
            READY
                .get()
                .expect("scheduler::init should have been called")
                .pop()
        }
        .unwrap_or(cpu.idle_thread.clone());

        let current_thread = cpu.current_thread.as_mut();

        let mut prev = match current_thread {
            None => None, // Dummy context
            Some(thread) => {
                // If the next thread and the current thread is the same, we will deadlock
                if Arc::ptr_eq(&thread.clone(), &next_thread) {
                    trace(TraceType::ContextSwitch(None));
                    return;
                }
                {
                    let thread = thread.lock();
                    trace(TraceType::ContextSwitch(Some(ThreadInfo {
                        cr3_frame: thread.cr3_frame.map(|c| c.start_address().as_u64()),
                        fs_base: thread.fs_base.as_u64(),
                        kstack: thread.kstack.as_ptr() as u64,
                        name: thread.name.as_deref(),
                        process: thread.process,
                        tid: thread.tid,
                    })));
                }
                debug_println!("Switching from {:?} to {:?}", thread, next_thread);
                Some(thread.lock())
            }
        };

        let next = { next_thread.lock().context.clone() }; // The lock will be released after this

        unsafe { PerCpu::get_cpu() }.next_thread = Some(next_thread.clone());

        unsafe {
            switch_to(
                prev.as_mut()
                    .map_or(&mut Context::new(), |p| &mut p.context),
                &next,
            );
        }
        forget(prev);
    });
}
