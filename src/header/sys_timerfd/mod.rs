//! `sys/timerfd.h` implementation.
//!
//! Non-POSIX, see <https://man7.org/linux/man-pages/man2/timerfd_create.2.html>.

use crate::{
    error::ResultExt,
    header::time::itimerspec,
    platform::types::{c_int, clockid_t},
};

/// Set the close-on-exec (`FD_CLOEXEC`) flag on the new file descriptor.
pub const TFD_CLOEXEC: c_int = 0x8_0000;
/// Set `O_NONBLOCK` on the new open file description.
pub const TFD_NONBLOCK: c_int = 0x800;
/// `timerfd_settime`: the value of the new setting is an absolute time on the clock of the timer.
pub const TFD_TIMER_ABSTIME: c_int = 1;
/// `timerfd_settime`: with an absolute time on `CLOCK_REALTIME`, a step of the calendar ends a
/// wait with `ECANCELED`. The stafeto platform refuses it with `EINVAL`.
pub const TFD_TIMER_CANCEL_ON_SET: c_int = 2;

/// Non-POSIX, see <https://man7.org/linux/man-pages/man2/timerfd_create.2.html>.
///
/// Creates a timer that is read through a file descriptor. Upon success, returns the
/// descriptor; upon error, `-1` with errno set.
#[unsafe(no_mangle)]
pub extern "C" fn timerfd_create(clockid: clockid_t, flags: c_int) -> c_int {
    #[cfg(stafeto)]
    let made = crate::platform::sys::timerfd_create(clockid, flags);
    #[cfg(not(stafeto))]
    let made: Result<c_int, crate::error::Errno> = {
        let _ = (clockid, flags);
        Err(crate::error::Errno(crate::header::errno::ENOSYS))
    };
    made.or_minus_one_errno()
}

/// Non-POSIX, see <https://man7.org/linux/man-pages/man2/timerfd_settime.2.html>.
///
/// Arms or disarms the timer of `fd`; the setting before goes to `old_value` when it is not
/// null. Returns 0, or `-1` with errno set.
///
/// # Safety
/// `new_value` is readable and `old_value` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timerfd_settime(
    fd: c_int,
    flags: c_int,
    new_value: *const itimerspec,
    old_value: *mut itimerspec,
) -> c_int {
    #[cfg(stafeto)]
    let set = {
        // SAFETY: the caller's promise.
        unsafe { crate::platform::sys::timerfd_settime(fd, flags, new_value, old_value) }
    };
    #[cfg(not(stafeto))]
    let set: Result<(), crate::error::Errno> = {
        let _ = (fd, flags, new_value, old_value);
        Err(crate::error::Errno(crate::header::errno::ENOSYS))
    };
    set.map(|()| 0).or_minus_one_errno()
}

/// Non-POSIX, see <https://man7.org/linux/man-pages/man2/timerfd_settime.2.html>.
///
/// Gives the time left to the next expiration and the period of the timer of `fd`.
///
/// # Safety
/// `curr_value` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn timerfd_gettime(fd: c_int, curr_value: *mut itimerspec) -> c_int {
    #[cfg(stafeto)]
    let got = {
        // SAFETY: the caller's promise.
        unsafe { crate::platform::sys::timerfd_gettime(fd, curr_value) }
    };
    #[cfg(not(stafeto))]
    let got: Result<(), crate::error::Errno> = {
        let _ = (fd, curr_value);
        Err(crate::error::Errno(crate::header::errno::ENOSYS))
    };
    got.map(|()| 0).or_minus_one_errno()
}
