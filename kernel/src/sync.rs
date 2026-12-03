use core::{
    cell::UnsafeCell,
    hint,
    mem::MaybeUninit,
    ops::{Deref, DerefMut},
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
};

use alloc::string::String;
use benchix_tracing::{LockStatus, TraceType};

use crate::console::trace;
#[cfg(feature = "stuck-lock-panic")]
use crate::panic::StackFrame;

#[derive(Debug)]
pub enum MutexTag {
    Owned(String),
    Static(&'static str),
}

impl MutexTag {
    pub fn get_ref(&self) -> &str {
        match self {
            MutexTag::Owned(s) => s,
            MutexTag::Static(s) => s,
        }
    }
}

/// Simple Mutex implemented using spinlocks
#[derive(Debug)]
pub struct Mutex<T> {
    locked: AtomicBool,
    inner: UnsafeCell<T>,
    pub tag: MutexTag,
    #[cfg(feature = "stuck-lock-panic")]
    stacktrace_buf: UnsafeCell<[u8; 1024]>,
    #[cfg(feature = "stuck-lock-panic")]
    stacktrace_offset: UnsafeCell<usize>,
}

unsafe impl<T: Send> Send for Mutex<T> {}
unsafe impl<T: Send> Sync for Mutex<T> {}

impl<T> !Send for MutexGuard<'_, T> {}
impl<T> !Sync for MutexGuard<'_, T> {}

pub struct MutexGuard<'a, T> {
    pub(self) outer: &'a Mutex<T>,
}

impl<T> DerefMut for MutexGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        unsafe { self.outer.inner.as_mut_unchecked() }
    }
}

impl<T> Deref for MutexGuard<'_, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        unsafe { self.outer.inner.as_ref_unchecked() }
    }
}

impl<T> Drop for MutexGuard<'_, T> {
    fn drop(&mut self) {
        trace(TraceType::Lock {
            tag: self.outer.tag.get_ref(),
            status: LockStatus::Released,
        });
        self.outer.locked.store(false, Ordering::Release);
    }
}

impl<'a, T> MutexGuard<'a, T> {
    pub fn map<U, F>(self, f: F) -> MappedMutexGuard<'a, T, U>
    where
        F: Fn(&mut T) -> &mut U,
    {
        MappedMutexGuard {
            data: f(unsafe { self.outer.inner.as_mut_unchecked() }),
            _outer: self,
        }
    }
}

pub struct MappedMutexGuard<'a, T, U> {
    data: &'a mut U,
    _outer: MutexGuard<'a, T>,
}

impl<T, U> DerefMut for MappedMutexGuard<'_, T, U> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.data
    }
}

impl<T, U> Deref for MappedMutexGuard<'_, T, U> {
    type Target = U;

    fn deref(&self) -> &Self::Target {
        self.data
    }
}

impl<T> Mutex<T> {
    /// Creates a Mutex with a given tag.
    pub const fn new(val: T, tag: MutexTag) -> Self {
        Self {
            locked: AtomicBool::new(false),
            inner: UnsafeCell::new(val),
            tag,
            #[cfg(feature = "stuck-lock-panic")]
            stacktrace_buf: UnsafeCell::new([0u8; _]),
            #[cfg(feature = "stuck-lock-panic")]
            stacktrace_offset: UnsafeCell::new(0),
        }
    }

    #[inline(always)] // This is done so the calling address for traces is that of the caller
    pub fn lock(&self) -> MutexGuard<'_, T> {
        trace(TraceType::Lock {
            tag: self.tag.get_ref(),
            status: LockStatus::Waiting,
        });

        #[allow(unused_variables, unused_mut)]
        let mut count = 0;

        while self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            hint::spin_loop();
            #[cfg(feature = "stuck-lock-panic")]
            {
                assert!(
                    count <= 10_000,
                    "Lock is stuck: {:?}\n{}",
                    self.tag,
                    unsafe {
                        str::from_utf8_unchecked(
                            &self.stacktrace_buf.as_ref_unchecked()
                                [..*self.stacktrace_offset.as_ref_unchecked()],
                        )
                    }
                );
                count += 1;
            }
        }

        // Lock acquired

        #[cfg(feature = "stuck-lock-panic")]
        {
            // update stackframes
            use crate::{panic::StackWalker, utils::BufWriter};

            let mut buf_writer = BufWriter::new(unsafe { self.stacktrace_buf.as_mut_unchecked() });
            StackWalker::new(StackFrame::from_current()).print_stack_trace(&mut buf_writer);

            *unsafe { self.stacktrace_offset.as_mut_unchecked() } = buf_writer.offset();
        }

        trace(TraceType::Lock {
            tag: self.tag.get_ref(),
            status: LockStatus::Acquired,
        });
        MutexGuard { outer: self }
    }

    #[inline(always)] // This is done so the calling address for traces is that of the caller
    pub unsafe fn force_unlock(&self) {
        trace(TraceType::Lock {
            tag: self.tag.get_ref(),
            status: LockStatus::ForceReleased,
        });
        self.locked.store(false, Ordering::Release);
    }
}

const UNINIT: u8 = 0;
const INITIALISING: u8 = 1;
const READY: u8 = 2;

pub struct OnceLock<T> {
    val: UnsafeCell<MaybeUninit<T>>,
    initialised: AtomicU8,
}

impl<T> Drop for OnceLock<T> {
    fn drop(&mut self) {
        if self.initialised.load(Ordering::Acquire) == READY {
            unsafe {
                self.val.as_mut_unchecked().assume_init_drop();
            }
        }
    }
}

#[derive(Debug)]
pub enum OnceLockError {
    AlreadyInitialised,
}

impl<T> OnceLock<T> {
    pub const fn new() -> Self {
        Self {
            val: UnsafeCell::new(MaybeUninit::uninit()),
            initialised: AtomicU8::new(UNINIT),
        }
    }

    pub fn try_init_once<F>(&self, initialiser: F) -> Result<(), OnceLockError>
    where
        F: FnOnce() -> T,
    {
        // Acquire initialise atomically
        if self
            .initialised
            .compare_exchange(UNINIT, INITIALISING, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            // Spin until ready (otherwise unusual state where try_init_once fails
            // but get() gives None)
            while self.initialised.load(Ordering::Acquire) != READY {
                hint::spin_loop();
            }
            return Err(OnceLockError::AlreadyInitialised);
        };

        unsafe {
            self.val.as_mut_unchecked().write(initialiser());
        }

        self.initialised.store(READY, Ordering::Release);

        Ok(())
    }

    pub fn get(&self) -> Option<&T> {
        if self.initialised.load(Ordering::Acquire) == READY {
            Some(unsafe { self.val.as_ref_unchecked().assume_init_ref() })
        } else {
            None
        }
    }
}

unsafe impl<T: Send + Sync> Send for OnceLock<T> {}
unsafe impl<T: Send + Sync> Sync for OnceLock<T> {}
