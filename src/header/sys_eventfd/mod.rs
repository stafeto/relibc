//! `sys/eventfd.h` implementation.
//!
//! Non-POSIX, see <https://man7.org/linux/man-pages/man2/eventfd.2.html>.

use crate::{
    error::ResultExt,
    header::unistd::{read, write},
    platform::types::{c_int, c_uint, c_void},
};

/// The type of the value `eventfd_read` and `eventfd_write` carry.
pub type eventfd_t = u64;

/// `read` gives 1 and lowers the counter by 1 (semaphore behaviour).
pub const EFD_SEMAPHORE: c_int = 1;
/// Set the close-on-exec (`FD_CLOEXEC`) flag on the new file descriptor.
pub const EFD_CLOEXEC: c_int = 0x8_0000;
/// Set `O_NONBLOCK` on the new open file description.
pub const EFD_NONBLOCK: c_int = 0x800;

/// Non-POSIX, see <https://man7.org/linux/man-pages/man2/eventfd.2.html>.
///
/// Creates a file descriptor for event notification with the counter
/// `initval`. Upon success, returns the descriptor; upon error, `-1` with
/// errno set.
#[unsafe(no_mangle)]
pub extern "C" fn eventfd(initval: c_uint, flags: c_int) -> c_int {
    #[cfg(stafeto)]
    let made = crate::platform::sys::eventfd(initval, flags);
    #[cfg(not(stafeto))]
    let made: Result<c_int, crate::error::Errno> = {
        let _ = (initval, flags);
        Err(crate::error::Errno(crate::header::errno::ENOSYS))
    };
    made.or_minus_one_errno()
}

/// Non-POSIX, see <https://man7.org/linux/man-pages/man3/eventfd_read.3.html>.
///
/// Reads the counter of the eventfd `fd` into `*value`: 0, or -1 with errno
/// set.
///
/// # Safety
/// `value` is valid for writes of 8 bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn eventfd_read(fd: c_int, value: *mut eventfd_t) -> c_int {
    // SAFETY: the caller's promise.
    if unsafe { read(fd, value.cast::<c_void>(), 8) } == 8 {
        0
    } else {
        -1
    }
}

/// Non-POSIX, see <https://man7.org/linux/man-pages/man3/eventfd_read.3.html>.
///
/// Adds `value` to the counter of the eventfd `fd`: 0, or -1 with errno set.
#[unsafe(no_mangle)]
pub extern "C" fn eventfd_write(fd: c_int, value: eventfd_t) -> c_int {
    // SAFETY: `value` is a local of 8 bytes.
    if unsafe { write(fd, (&raw const value).cast::<c_void>(), 8) } == 8 {
        0
    } else {
        -1
    }
}
