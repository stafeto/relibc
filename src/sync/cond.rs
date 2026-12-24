// Used design from https://www.remlab.net/op/futex-condvar.shtml

use crate::{
    error::Errno,
    header::{
        errno::{EINVAL, ETIMEDOUT},
        pthread::{PTHREAD_PROCESS_PRIVATE, RlctMutex},
        time::{
            CLOCK_MONOTONIC, CLOCK_REALTIME, realtime_reached, timespec,
            timespec_realtime_to_monotonic,
        },
    },
    platform::types::clockid_t,
};

use core::sync::atomic::{AtomicU32 as AtomicUint, Ordering};

/// The attributes of a condition in the 4 bytes of musl's `pthread_condattr_t`
/// (the zero object is the default: CLOCK_REALTIME, PTHREAD_PROCESS_PRIVATE).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct CondAttr {
    clock: u16,
    pshared: u16,
}

impl CondAttr {
    pub fn clock(&self) -> clockid_t {
        clockid_t::from(self.clock)
    }
    pub fn set_clock(&mut self, clock: clockid_t) {
        self.clock = clock as u16;
    }
    pub fn pshared(&self) -> i32 {
        i32::from(self.pshared)
    }
    pub fn set_pshared(&mut self, pshared: i32) {
        self.pshared = pshared as u16;
    }
}

impl Default for CondAttr {
    fn default() -> Self {
        Self {
            // defaults according to POSIX
            clock: CLOCK_REALTIME as u16,            // for timedwait
            pshared: PTHREAD_PROCESS_PRIVATE as u16, // TODO
        }
    }
}

/// `cur` counts in steps of two; its lowest bit says the condition waits
/// on CLOCK_MONOTONIC (`pthread_condattr_setclock`) when `timedwait` is
/// given an absolute time, and CLOCK_REALTIME when it is clear (so that
/// PTHREAD_COND_INITIALIZER, all zero, is the default).
const MONOTONIC: u32 = 1;

pub struct Cond {
    cur: AtomicUint,
    prev: AtomicUint,
}

type Result<T, E = Errno> = core::result::Result<T, E>;

impl Default for Cond {
    fn default() -> Self {
        Self::new()
    }
}

impl Cond {
    pub fn new() -> Self {
        Self {
            cur: AtomicUint::new(0),
            prev: AtomicUint::new(0),
        }
    }
    /// A condition whose `timedwait` takes a time of `clock`.
    pub fn with_clock(clock: clockid_t) -> Self {
        let cond = Self::new();
        if clock == CLOCK_MONOTONIC {
            cond.cur.store(MONOTONIC, Ordering::Relaxed);
        }
        cond
    }
    fn wake(&self, count: i32) -> Result<(), Errno> {
        // This is formally correct as long as we don't have more than u32::MAX threads.
        let prev = self.prev.load(Ordering::Relaxed) & !MONOTONIC;
        let clock = self.cur.load(Ordering::Relaxed) & MONOTONIC;
        self.cur
            .store((prev | clock).wrapping_add(2), Ordering::Relaxed);

        crate::sync::futex_wake(&self.cur, count);
        Ok(())
    }
    pub fn broadcast(&self) -> Result<(), Errno> {
        self.wake(i32::MAX)
    }
    pub fn signal(&self) -> Result<(), Errno> {
        self.broadcast()
        //self.wake(1)
    }
    pub fn clockwait(
        &self,
        mutex: &RlctMutex,
        timeout: &timespec,
        clock_id: clockid_t,
    ) -> Result<(), Errno> {
        let relative = match clock_id {
            // FUTEX expect monotonic clock
            CLOCK_MONOTONIC => timeout.clone(),
            CLOCK_REALTIME => timespec_realtime_to_monotonic(timeout)?,
            _ => return Err(Errno(EINVAL)),
        };

        match self.wait_inner(mutex, Some(&relative)) {
            // The calendar is behind the wait: a spurious wake, which the caller's loop
            // turns into a wait for the rest.
            Err(Errno(ETIMEDOUT)) if clock_id == CLOCK_REALTIME && !realtime_reached(timeout) => {
                Ok(())
            }
            waited => waited,
        }
    }
    pub fn timedwait(&self, mutex: &RlctMutex, timeout: &timespec) -> Result<(), Errno> {
        let clock = if self.cur.load(Ordering::Relaxed) & MONOTONIC != 0 {
            CLOCK_MONOTONIC
        } else {
            CLOCK_REALTIME
        };
        self.clockwait(mutex, timeout, clock)
    }
    fn wait_inner(&self, mutex: &RlctMutex, timeout: Option<&timespec>) -> Result<(), Errno> {
        self.wait_inner_generic(|| mutex.unlock(), || mutex.lock(), timeout)
    }
    pub fn wait_inner_typedmutex<'lock, T>(
        &self,
        guard: crate::sync::MutexGuard<'lock, T>,
    ) -> crate::sync::MutexGuard<'lock, T> {
        let mut newguard = None;
        let lock = guard.mutex;
        self.wait_inner_generic(
            move || {
                drop(guard);
                Ok(())
            },
            || {
                newguard = Some(lock.lock());
                Ok(())
            },
            None,
        )
        .unwrap();
        newguard.unwrap()
    }
    // TODO: FUTEX_REQUEUE
    fn wait_inner_generic(
        &self,
        unlock: impl FnOnce() -> Result<()>,
        lock: impl FnOnce() -> Result<()>,
        deadline: Option<&timespec>,
    ) -> Result<(), Errno> {
        // TODO: Error checking for certain types (i.e. robust and errorcheck) of mutexes, e.g. if the
        // mutex is not locked.
        let current = self.cur.load(Ordering::Relaxed);
        self.prev.store(current, Ordering::Relaxed);

        unlock()?;
        let futex_r = crate::sync::futex_wait(&self.cur, current, deadline);
        lock()?;

        match futex_r {
            super::FutexWaitResult::Waited => Ok(()),
            super::FutexWaitResult::Stale => Ok(()),
            super::FutexWaitResult::TimedOut => Err(Errno(ETIMEDOUT)),
        }
    }
    pub fn wait(&self, mutex: &RlctMutex) -> Result<(), Errno> {
        self.wait_inner(mutex, None)
    }
}
