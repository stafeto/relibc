use core::{
    cell::UnsafeCell,
    fmt, ops,
    sync::atomic::{AtomicU32, Ordering},
};

use crate::{
    error::{Errno, Result},
    header::{
        errno::{EDEADLK, EINVAL, ETIMEDOUT},
        time::{CLOCK_MONOTONIC, CLOCK_REALTIME, timespec, timespec_realtime_to_monotonic},
    },
    platform::{Pal, Sys, types::clockid_t},
    pthread::Pshared,
};

pub struct InnerRwLock {
    state: AtomicU32,
    /// The thread that holds the lock for writing, else 0: a writer that
    /// asks again is EDEADLK.
    writer: AtomicU32,
}
// PTHREAD_RWLOCK_INITIALIZER is defined as "all zeroes".

const WAITING_WR: u32 = 1 << (u32::BITS - 1);
/// The lock was made to prefer writers (PTHREAD_RWLOCK_PREFER_WRITER_NONRECURSIVE_NP):
/// a reader waits while a writer does.
const PREFER_WR: u32 = 1 << (u32::BITS - 2);
const COUNT_MASK: u32 = PREFER_WR - 1;
const EXCLUSIVE: u32 = COUNT_MASK;

// TODO: Optimize for short waits and long waits, using AtomicLock::wait_until, but still
// supporting timeouts.
// TODO: Add futex ops that use bitmasks.

impl InnerRwLock {
    pub const fn new(_pshared: Pshared) -> Self {
        Self {
            state: AtomicU32::new(0),
            writer: AtomicU32::new(0),
        }
    }
    /// A lock that prefers writers when `prefer_writers`.
    pub const fn with_kind(pshared: Pshared, prefer_writers: bool) -> Self {
        let mut lock = Self::new(pshared);
        if prefer_writers {
            lock.state = AtomicU32::new(PREFER_WR);
        }
        lock
    }
    fn translate_timeout(deadline: Option<(&timespec, i32)>) -> Result<Option<timespec>, Errno> {
        let relative = match deadline {
            // FUTEX expect monotonic clock
            Some((abstime, CLOCK_MONOTONIC)) => Some(abstime.clone()),
            Some((abstime, CLOCK_REALTIME)) => Some(timespec_realtime_to_monotonic(abstime)?),
            None => None,
            _ => {
                return Err(Errno(EINVAL));
            }
        };
        Ok(relative)
    }
    /// What a wait that timed out does next: a deadline of the calendar that is not reached
    /// yet is converted again (ETIMEDOUT once it is), any other has passed.
    fn translate_again(
        deadline: Option<(&timespec, i32)>,
    ) -> Result<Option<timespec>, Errno> {
        match deadline {
            Some((_, CLOCK_REALTIME)) => Self::translate_timeout(deadline),
            _ => Err(Errno(ETIMEDOUT)),
        }
    }
    pub fn acquire_write_lock(
        &self,
        deadline: Option<(&timespec, clockid_t)>,
    ) -> Result<(), Errno> {
        let me = Sys::gettid() as u32;
        // The lock held already by this thread for writing: a thread that
        // asks again would wait for itself.
        if self.state.load(Ordering::Relaxed) & COUNT_MASK == EXCLUSIVE
            && self.writer.load(Ordering::Relaxed) == me
        {
            return Err(Errno(EDEADLK));
        }
        // A lock that can be had at once is had, whatever the time.
        if self.try_acquire_write_lock().is_ok() {
            self.writer.store(me, Ordering::Relaxed);
            return Ok(());
        }
        let mut relative = Self::translate_timeout(deadline)?;
        let kind = self.state.load(Ordering::Relaxed) & PREFER_WR;
        let mut waiting_wr = self.state.load(Ordering::Relaxed) & WAITING_WR;

        loop {
            match self.state.compare_exchange_weak(
                waiting_wr | kind,
                EXCLUSIVE | kind,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(actual) => {
                    let expected = if actual & COUNT_MASK != EXCLUSIVE {
                        // Set the exclusive bit, but only if we're waiting for readers, to avoid
                        // reader starvation by overprioritizing write locks.
                        self.state.fetch_or(WAITING_WR, Ordering::Relaxed);

                        actual | WAITING_WR
                    } else {
                        actual
                    };
                    waiting_wr = expected & WAITING_WR;

                    if actual & COUNT_MASK > 0 {
                        if crate::sync::futex_wait(&self.state, expected, relative.as_ref())
                            == super::FutexWaitResult::TimedOut
                        {
                            relative = Self::translate_again(deadline)?;
                        }
                    } else {
                        // We must avoid blocking indefinitely in our `futex_wait()`, in this case
                        // where it's possible that `self.state == expected` but our futex might
                        // never be woken again, because it's possible that all other threads
                        // already did their `futex_wake()` before we would've done our
                        // `futex_wait()`.
                    }
                }
            }
        }

        self.writer.store(me, Ordering::Relaxed);
        Ok(())
    }
    pub fn acquire_read_lock(&self, deadline: Option<(&timespec, clockid_t)>) -> Result<(), Errno> {
        if self.try_acquire_read_lock().is_ok() {
            return Ok(());
        }
        let mut relative = Self::translate_timeout(deadline)?;
        while let Err(old) = self.try_acquire_read_lock() {
            if crate::sync::futex_wait(&self.state, old, relative.as_ref())
                == super::FutexWaitResult::TimedOut
            {
                relative = Self::translate_again(deadline)?;
            }
        }

        Ok(())
    }
    pub fn try_acquire_read_lock(&self) -> Result<(), u32> {
        let mut cached = self.state.load(Ordering::Acquire);

        loop {
            let waiting_wr = cached & WAITING_WR;
            let kind = cached & PREFER_WR;
            // A lock that prefers writers keeps readers out while a writer
            // waits.
            if kind != 0 && waiting_wr != 0 {
                return Err(cached);
            }
            let old = if cached & COUNT_MASK == EXCLUSIVE {
                0
            } else {
                cached & COUNT_MASK
            };
            let new = old + 1;

            // TODO: Return with error code instead?
            assert_ne!(
                new & COUNT_MASK,
                EXCLUSIVE,
                "maximum number of rwlock readers reached"
            );

            match self.state.compare_exchange_weak(
                (old & COUNT_MASK) | waiting_wr | kind,
                new | waiting_wr | kind,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => return Ok(()),

                Err(value) if value & COUNT_MASK == EXCLUSIVE => return Err(value),
                Err(value) => {
                    cached = value;
                    // TODO: SCHED_YIELD?
                    core::hint::spin_loop();
                }
            }
        }
    }
    pub fn try_acquire_write_lock(&self) -> Result<(), u32> {
        let kind = self.state.load(Ordering::Relaxed) & PREFER_WR;
        let mut waiting_wr = self.state.load(Ordering::Relaxed) & WAITING_WR;

        loop {
            match self.state.compare_exchange_weak(
                waiting_wr | kind,
                EXCLUSIVE | kind,
                Ordering::Acquire,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    self.writer
                        .store(Sys::gettid() as u32, Ordering::Relaxed);
                    return Ok(());
                }
                Err(actual) if actual & COUNT_MASK > 0 => return Err(actual),
                Err(can_retry) => {
                    waiting_wr = can_retry & WAITING_WR;

                    core::hint::spin_loop();
                    continue;
                }
            }
        }
    }

    pub fn unlock(&self) {
        let state = self.state.load(Ordering::Relaxed);

        if state & COUNT_MASK == EXCLUSIVE {
            // Unlocking a write lock.
            self.writer.store(0, Ordering::Relaxed);

            // This discards the writer-waiting bit, in order to ensure some level of fairness
            // between read and write locks.
            self.state.store(state & PREFER_WR, Ordering::Release);

            let _ = crate::sync::futex_wake(&self.state, i32::MAX);
        } else {
            // Unlocking a read lock. Subtract one from the reader count, but preserve the
            // WAITING_WR bit.

            if self.state.fetch_sub(1, Ordering::Release) & COUNT_MASK == 1 {
                let _ = crate::sync::futex_wake(&self.state, i32::MAX);
            }
        }
    }
}

pub struct RwLock<T: ?Sized> {
    inner: InnerRwLock,
    data: UnsafeCell<T>,
}

unsafe impl<T: ?Sized + Send> Send for RwLock<T> {}
unsafe impl<T: ?Sized + Send + Sync> Sync for RwLock<T> {}

impl<T> RwLock<T> {
    pub const fn new(val: T) -> Self {
        Self {
            inner: InnerRwLock::new(Pshared::Private),
            data: UnsafeCell::new(val),
        }
    }
}

impl<T: ?Sized> RwLock<T> {
    pub fn read(&self) -> ReadGuard<'_, T> {
        let _ = self.inner.acquire_read_lock(None);
        unsafe { ReadGuard::new(self) }
    }

    pub fn write(&self) -> WriteGuard<'_, T> {
        let _ = self.inner.acquire_write_lock(None);
        unsafe { WriteGuard::new(self) }
    }

    pub fn try_read(&self) -> Option<ReadGuard<'_, T>> {
        if self.inner.try_acquire_read_lock().is_ok() {
            Some(unsafe { ReadGuard::new(self) })
        } else {
            None
        }
    }

    pub fn try_write(&self) -> Option<WriteGuard<'_, T>> {
        if self.inner.try_acquire_write_lock().is_ok() {
            Some(unsafe { WriteGuard::new(self) })
        } else {
            None
        }
    }
}

pub struct ReadGuard<'a, T: ?Sized + 'a> {
    lock: &'a RwLock<T>,
}

impl<T: ?Sized> !Send for ReadGuard<'_, T> {}
unsafe impl<T: ?Sized + Sync> Sync for ReadGuard<'_, T> {}

impl<'a, T: ?Sized> ReadGuard<'a, T> {
    unsafe fn new(lock: &'a RwLock<T>) -> Self {
        Self { lock }
    }
}

impl<'a, T: ?Sized> ops::Deref for ReadGuard<'a, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        // SAFETY: We have shared reference to the data.
        unsafe { &*self.lock.data.get() }
    }
}

impl<'a, T: ?Sized> Drop for ReadGuard<'a, T> {
    fn drop(&mut self) {
        self.lock.inner.unlock();
    }
}

impl<'a, T: ?Sized + fmt::Debug> fmt::Debug for ReadGuard<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl<'a, T: ?Sized + fmt::Display> fmt::Display for ReadGuard<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&**self, f)
    }
}

pub struct WriteGuard<'a, T: ?Sized + 'a> {
    lock: &'a RwLock<T>,
}

impl<T: ?Sized> !Send for WriteGuard<'_, T> {}
unsafe impl<T: ?Sized + Sync> Sync for WriteGuard<'_, T> {}

impl<'a, T: ?Sized> WriteGuard<'a, T> {
    unsafe fn new(lock: &'a RwLock<T>) -> Self {
        Self { lock }
    }
}

impl<'a, T: ?Sized> ops::Deref for WriteGuard<'a, T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        // SAFETY: We have exclusive reference to the data.
        unsafe { &*self.lock.data.get() }
    }
}

impl<'a, T: ?Sized> ops::DerefMut for WriteGuard<'a, T> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        // SAFETY: We have exclusive reference to the data.
        unsafe { &mut *self.lock.data.get() }
    }
}

impl<'a, T: ?Sized> Drop for WriteGuard<'a, T> {
    fn drop(&mut self) {
        self.lock.inner.unlock();
    }
}

impl<'a, T: ?Sized + fmt::Debug> fmt::Debug for WriteGuard<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl<'a, T: ?Sized + fmt::Display> fmt::Display for WriteGuard<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&**self, f)
    }
}
