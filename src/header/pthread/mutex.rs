// FIXME(andypython): remove this when #![allow(warnings, unused_variables)] is
// dropped from src/lib.rs.
#![warn(warnings, unused_variables)]

use super::*;
use crate::error::Errno;
pub use crate::sync::pthread_mutex::RlctMutex;

// PTHREAD_MUTEX_INITIALIZER is defined in bits_pthread/cbindgen.toml

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutex_consistent.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_consistent(mutex: *mut pthread_mutex_t) -> c_int {
    e((unsafe { &*mutex.cast::<RlctMutex>() }).make_consistent())
}
/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutex_destroy.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_destroy(mutex: *mut pthread_mutex_t) -> c_int {
    // No-op
    unsafe { core::ptr::drop_in_place(mutex.cast::<RlctMutex>()) };
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutex_getprioceiling.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_getprioceiling(
    mutex: *const pthread_mutex_t,
    prioceiling: *mut c_int,
) -> c_int {
    match (unsafe { &*mutex.cast::<RlctMutex>() }).prioceiling() {
        Ok(value) => {
            unsafe { prioceiling.write(value) };
            0
        }
        Err(Errno(errno)) => errno,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutex_init.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_init(
    mutex: *mut pthread_mutex_t,
    attr: *const pthread_mutexattr_t,
) -> c_int {
    let attr = unsafe { attr.cast::<RlctMutexAttr>().as_ref() }
        .cloned()
        .unwrap_or_default();

    match RlctMutex::new(&attr) {
        Ok(new) => {
            unsafe { mutex.cast::<RlctMutex>().write(new) };

            0
        }
        Err(Errno(errno)) => errno,
    }
}
/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutex_lock.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_lock(mutex: *mut pthread_mutex_t) -> c_int {
    e((unsafe { &*mutex.cast::<RlctMutex>() }).lock())
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutex_setprioceiling.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_setprioceiling(
    mutex: *mut pthread_mutex_t,
    prioceiling: c_int,
    old_prioceiling: *mut c_int,
) -> c_int {
    match (unsafe { &*mutex.cast::<RlctMutex>() }).replace_prioceiling(prioceiling) {
        Ok(old) => {
            unsafe { old_prioceiling.write(old) };
            0
        }
        Err(Errno(errno)) => errno,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutex_timedlock.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_timedlock(
    mutex: *mut pthread_mutex_t,
    abstime: &timespec,
) -> c_int {
    e((unsafe { &*mutex.cast::<RlctMutex>() }).lock_with_timeout(abstime))
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutex_trylock.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_trylock(mutex: *mut pthread_mutex_t) -> c_int {
    e((unsafe { &*mutex.cast::<RlctMutex>() }).try_lock())
}
/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutex_unlock.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_unlock(mutex: *mut pthread_mutex_t) -> c_int {
    e((unsafe { &*mutex.cast::<RlctMutex>() }).unlock())
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_destroy.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_destroy(attr: *mut pthread_mutexattr_t) -> c_int {
    // No-op
    unsafe { core::ptr::drop_in_place(attr.cast::<RlctMutexAttr>()) };
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_getprioceiling.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_getprioceiling(
    attr: *const pthread_mutexattr_t,
    prioceiling: &mut c_int,
) -> c_int {
    *prioceiling = c_int::from(unsafe { &*attr.cast::<RlctMutexAttr>() }.prioceiling);
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_getprotocol.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_getprotocol(
    attr: *const pthread_mutexattr_t,
    protocol: &mut c_int,
) -> c_int {
    *protocol = c_int::from(unsafe { &*attr.cast::<RlctMutexAttr>() }.protocol);
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_getpshared.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_getpshared(
    attr: *const pthread_mutexattr_t,
    pshared: &mut c_int,
) -> c_int {
    *pshared = unsafe { &*attr.cast::<RlctMutexAttr>() }.pshared();
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_getrobust.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_getrobust(
    attr: *const pthread_mutexattr_t,
    robust: &mut c_int,
) -> c_int {
    *robust = unsafe { &*attr.cast::<RlctMutexAttr>() }.robust();
    0
}
/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_gettype.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_gettype(
    attr: *const pthread_mutexattr_t,
    ty: &mut c_int,
) -> c_int {
    *ty = c_int::from(unsafe { &*attr.cast::<RlctMutexAttr>() }.ty);
    0
}
/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_init.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_init(attr: *mut pthread_mutexattr_t) -> c_int {
    unsafe { attr.cast::<RlctMutexAttr>().write(RlctMutexAttr::default()) };
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_setprioceiling.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_setprioceiling(
    attr: *mut pthread_mutexattr_t,
    prioceiling: c_int,
) -> c_int {
    // The priorities of SCHED_FIFO and SCHED_RR: 1 to 32.
    if !(1..=32).contains(&prioceiling) {
        return crate::header::errno::EINVAL;
    }
    unsafe { &mut *attr.cast::<RlctMutexAttr>() }.prioceiling = prioceiling as u8;
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_setprotocol.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_setprotocol(
    attr: *mut pthread_mutexattr_t,
    protocol: c_int,
) -> c_int {
    if !matches!(
        protocol,
        PTHREAD_PRIO_NONE | PTHREAD_PRIO_INHERIT | PTHREAD_PRIO_PROTECT
    ) {
        return crate::header::errno::EINVAL;
    }
    unsafe { &mut *attr.cast::<RlctMutexAttr>() }.protocol = protocol as u8;
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_setpshared.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_setpshared(
    attr: *mut pthread_mutexattr_t,
    pshared: c_int,
) -> c_int {
    if !matches!(pshared, PTHREAD_PROCESS_PRIVATE | PTHREAD_PROCESS_SHARED) {
        return crate::header::errno::EINVAL;
    }
    unsafe { &mut *attr.cast::<RlctMutexAttr>() }.set_pshared(pshared);
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_setrobust.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_setrobust(
    attr: *mut pthread_mutexattr_t,
    robust: c_int,
) -> c_int {
    if !matches!(robust, PTHREAD_MUTEX_STALLED | PTHREAD_MUTEX_ROBUST) {
        return crate::header::errno::EINVAL;
    }
    unsafe { &mut *attr.cast::<RlctMutexAttr>() }.set_robust(robust);
    0
}
/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutexattr_settype.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_settype(
    attr: *mut pthread_mutexattr_t,
    ty: c_int,
) -> c_int {
    if !matches!(
        ty,
        PTHREAD_MUTEX_NORMAL | PTHREAD_MUTEX_ERRORCHECK | PTHREAD_MUTEX_RECURSIVE
    ) {
        return crate::header::errno::EINVAL;
    }
    unsafe { &mut *attr.cast::<RlctMutexAttr>() }.ty = ty as u8;
    0
}

/// The attributes of a mutex in the 4 bytes of musl's `pthread_mutexattr_t`.
#[repr(C)]
#[derive(Clone)]
pub(crate) struct RlctMutexAttr {
    /// 1 to 32.
    pub prioceiling: u8,
    /// PTHREAD_PRIO_NONE, PTHREAD_PRIO_INHERIT or PTHREAD_PRIO_PROTECT.
    pub protocol: u8,
    /// PTHREAD_MUTEX_NORMAL, PTHREAD_MUTEX_RECURSIVE or PTHREAD_MUTEX_ERRORCHECK.
    pub ty: u8,
    /// `SHARED` for PTHREAD_PROCESS_SHARED, `ROBUST` for PTHREAD_MUTEX_ROBUST.
    bits: u8,
}

const ATTR_SHARED: u8 = 1;
const ATTR_ROBUST: u8 = 2;

impl RlctMutexAttr {
    pub const fn default_const() -> Self {
        Self {
            bits: 0,
            protocol: PTHREAD_PRIO_NONE as u8,
            // The highest priority: a mutex of PTHREAD_PRIO_PROTECT with no
            // ceiling of its own can be locked by any thread.
            prioceiling: 32,
            ty: PTHREAD_MUTEX_DEFAULT as u8,
        }
    }
    /// The attributes of a recursive mutex, which the library's own locks use.
    pub const fn recursive() -> Self {
        let mut attr = Self::default_const();
        attr.ty = PTHREAD_MUTEX_RECURSIVE as u8;
        attr
    }
    pub const fn pshared(&self) -> c_int {
        if self.bits & ATTR_SHARED != 0 {
            PTHREAD_PROCESS_SHARED
        } else {
            PTHREAD_PROCESS_PRIVATE
        }
    }
    pub fn set_pshared(&mut self, pshared: c_int) {
        if pshared == PTHREAD_PROCESS_SHARED {
            self.bits |= ATTR_SHARED;
        } else {
            self.bits &= !ATTR_SHARED;
        }
    }
    pub const fn robust(&self) -> c_int {
        if self.bits & ATTR_ROBUST != 0 {
            PTHREAD_MUTEX_ROBUST
        } else {
            PTHREAD_MUTEX_STALLED
        }
    }
    pub fn set_robust(&mut self, robust: c_int) {
        if robust == PTHREAD_MUTEX_ROBUST {
            self.bits |= ATTR_ROBUST;
        } else {
            self.bits &= !ATTR_ROBUST;
        }
    }
}

impl Default for RlctMutexAttr {
    fn default() -> Self {
        Self::default_const()
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/pthread_mutex_clocklock.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_clocklock(
    mutex: *mut pthread_mutex_t,
    clock_id: crate::platform::types::clockid_t,
    abstime: &timespec,
) -> c_int {
    use crate::header::time::{CLOCK_MONOTONIC, CLOCK_REALTIME, clock_gettime};
    if clock_id == CLOCK_REALTIME {
        return unsafe { pthread_mutex_timedlock(mutex, abstime) };
    }
    if clock_id != CLOCK_MONOTONIC {
        return crate::header::errno::EINVAL;
    }
    // The deadline is moved to the calendar by the time that is left to it.
    let mut monotonic = timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    let mut realtime = timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    unsafe {
        clock_gettime(CLOCK_MONOTONIC, &mut monotonic);
        clock_gettime(CLOCK_REALTIME, &mut realtime);
    }
    let mut sec = abstime.tv_sec - monotonic.tv_sec + realtime.tv_sec;
    let mut nsec = abstime.tv_nsec - monotonic.tv_nsec + realtime.tv_nsec;
    if nsec < 0 {
        nsec += 1_000_000_000;
        sec -= 1;
    }
    if nsec >= 1_000_000_000 {
        nsec -= 1_000_000_000;
        sec += 1;
    }
    let deadline = timespec {
        tv_sec: sec,
        tv_nsec: nsec,
    };
    unsafe { pthread_mutex_timedlock(mutex, &deadline) }
}
