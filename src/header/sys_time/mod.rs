//! `sys/time.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/sys_time.h.html>.
//!
//! Note that since the Open Group Base Specifications Issue 8, the
//! [`timeval`] struct has been moved to
//! the [`sys/select.h`](crate::header::sys_select) header.

use crate::{
    c_str::CStr,
    error::ResultExt,
    header::{
        errno::EINVAL,
        sys_select::timeval,
        sys_timex::{ADJ_OFFSET_SINGLESHOT, ADJ_OFFSET_SS_READ, adjtimex, timex},
        time::timespec,
    },
    out::Out,
    platform::{
        Pal, PalSignal, Sys,
        types::{c_char, c_int, c_long, c_uint},
    },
};

/// See <https://pubs.opengroup.org/onlinepubs/9699919799/basedefs/sys_time.h.html>.
///
/// # Deprecation
/// The `ITIMER_REAL` symbolic constant was marked obsolescent in the Open
/// Group Base Specifications Issue 7, and removed in Issue 8.
#[deprecated]
pub const ITIMER_REAL: c_int = 0;

/// See <https://pubs.opengroup.org/onlinepubs/9699919799/basedefs/sys_time.h.html>.
///
/// # Deprecation
/// The `ITIMER_VIRTUAL` symbolic constant was marked obsolescent in the Open
/// Group Base Specifications Issue 7, and removed in Issue 8.
#[deprecated]
pub const ITIMER_VIRTUAL: c_int = 1;

/// See <https://pubs.opengroup.org/onlinepubs/9699919799/basedefs/sys_time.h.html>.
///
/// # Deprecation
/// The `ITIMER_PROF` symbolic constant was marked obsolescent in the Open
/// Group Base Specifications Issue 7, and removed in Issue 8.
#[deprecated]
pub const ITIMER_PROF: c_int = 2;

/// See <https://pubs.opengroup.org/onlinepubs/9699919799/basedefs/sys_time.h.html>.
///
/// # Deprecation
/// The `itimerval` struct was marked obsolescent in the Open Group Base
/// Specifications Issue 7, and removed in Issue 8.
#[deprecated]
#[repr(C)]
#[derive(Default)]
pub struct itimerval {
    pub it_interval: timeval,
    pub it_value: timeval,
}

/// Non-POSIX, see <https://www.man7.org/linux/man-pages/man2/gettimeofday.2.html>.
#[repr(C)]
#[derive(Default)]
pub struct timezone {
    pub tz_minuteswest: c_int,
    pub tz_dsttime: c_int,
}

/// See <https://pubs.opengroup.org/onlinepubs/9699919799/functions/getitimer.html>.
///
/// # Deprecation
/// The `getitimer()` function was marked obsolescent in the Open Group Base
/// Specifications Issue 7, and removed in Issue 8.
#[deprecated]
#[expect(deprecated)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getitimer(which: c_int, value: *mut itimerval) -> c_int {
    Sys::getitimer(which, unsafe { &mut *value })
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9699919799/functions/gettimeofday.html>.
///
/// See also <https://www.man7.org/linux/man-pages/man2/gettimeofday.2.html>
/// for further details on the `tzp` argument.
///
/// # Deprecation
/// The `gettimeofday()` function was marked obsolescent in the Open Group Base
/// Specifications Issue 7, and removed in Issue 8.
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn gettimeofday(tp: *mut timeval, tzp: *mut timezone) -> c_int {
    Sys::gettimeofday(unsafe { Out::nonnull(tp) }, unsafe { Out::nullable(tzp) })
        .map(|()| 0)
        .or_minus_one_errno()
}

/// Non-POSIX, see <https://man7.org/linux/man-pages/man3/adjtime.3.html>: corrects
/// CLOCK_REALTIME by `delta` at 500 ppm. `old` gets what was left of the correction before.
///
/// # Safety
/// `delta` is null or readable and `old` null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn adjtime(delta: *const timeval, old: *mut timeval) -> c_int {
    // SAFETY: a zero `struct timex` is valid.
    let mut tx: timex = unsafe { core::mem::zeroed() };
    tx.modes = ADJ_OFFSET_SS_READ as c_uint;
    // SAFETY: the caller's promise.
    if let Some(delta) = unsafe { delta.as_ref() } {
        // The bounds of musl.
        if delta.tv_sec > 1000 || delta.tv_sec < -1000 || delta.tv_usec > 1_000_000_000 {
            crate::platform::ERRNO.set(EINVAL);
            return -1;
        }
        tx.offset = delta.tv_sec as c_long * 1_000_000 + delta.tv_usec as c_long;
        tx.modes = ADJ_OFFSET_SINGLESHOT as c_uint;
    }
    // SAFETY: `tx` is writable.
    if unsafe { adjtimex(&raw mut tx) } < 0 {
        return -1;
    }
    // SAFETY: the caller's promise.
    if let Some(old) = unsafe { old.as_mut() } {
        old.tv_sec = (tx.offset.div_euclid(1_000_000)) as _;
        old.tv_usec = (tx.offset.rem_euclid(1_000_000)) as _;
    }
    0
}

// `select()` declared in `sys/select.h`, as specified in modern POSIX

/// See <https://pubs.opengroup.org/onlinepubs/9699919799/functions/getitimer.html>.
///
/// # Deprecation
/// The `setitimer()` function was marked obsolescent in the Open Group Base
/// Specifications Issue 7, and removed in Issue 8.
#[deprecated]
#[expect(deprecated)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setitimer(
    which: c_int,
    value: *const itimerval,
    ovalue: *mut itimerval,
) -> c_int {
    // TODO setitimer is unimplemented on Redox
    Sys::setitimer(which, unsafe { &*value }, unsafe { ovalue.as_mut() })
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/utimes.html>.
///
/// # Deprecation
/// The `utimes()` function was marked legacy in the Open Group Base
/// Specifications Issue 6, and then unmarked in Issue 7.
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utimes(path: *const c_char, times: *const timeval) -> c_int {
    let path = unsafe { CStr::from_ptr(path) };
    let times_spec = if times.is_null() {
        None
    } else {
        Some([
            timespec {
                tv_sec: unsafe { (*times).tv_sec },
                tv_nsec: c_long::from(unsafe { (*times).tv_usec }) * 1000,
            },
            timespec {
                tv_sec: unsafe { (*times.add(1)).tv_sec },
                tv_nsec: c_long::from(unsafe { (*times.add(1)).tv_usec }) * 1000,
            },
        ])
    };
    let times_ptr = match &times_spec {
        Some(times_spec) => times_spec.as_ptr(),
        // Nullptr is valid here, it means "use current time"
        None => core::ptr::null(),
    };
    unsafe { Sys::utimens(path, times_ptr) }
        .map(|()| 0)
        .or_minus_one_errno()
}
