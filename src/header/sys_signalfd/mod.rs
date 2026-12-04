//! `sys/signalfd.h` implementation.
//!
//! Non-POSIX, see <https://man7.org/linux/man-pages/man2/signalfd.2.html>.

use crate::{
    error::ResultExt,
    header::bits_sigset_t::sigset_t,
    platform::types::{c_int, c_uchar},
};

/// Set the close-on-exec (`FD_CLOEXEC`) flag on the new file descriptor.
pub const SFD_CLOEXEC: c_int = 0x8_0000;
/// Set `O_NONBLOCK` on the new open file description.
pub const SFD_NONBLOCK: c_int = 0x800;

/// The record a `read` of a signalfd gives: 128 bytes, the layout of the Linux kernel.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct signalfd_siginfo {
    pub ssi_signo: u32,
    pub ssi_errno: i32,
    pub ssi_code: i32,
    pub ssi_pid: u32,
    pub ssi_uid: u32,
    pub ssi_fd: i32,
    pub ssi_tid: u32,
    pub ssi_band: u32,
    pub ssi_overrun: u32,
    pub ssi_trapno: u32,
    pub ssi_status: i32,
    pub ssi_int: i32,
    pub ssi_ptr: u64,
    pub ssi_utime: u64,
    pub ssi_stime: u64,
    pub ssi_addr: u64,
    pub ssi_addr_lsb: u16,
    pub __pad2: u16,
    pub ssi_syscall: i32,
    pub ssi_call_addr: u64,
    pub ssi_arch: u32,
    pub __pad: [c_uchar; 28],
}

const _: () = assert!(core::mem::size_of::<signalfd_siginfo>() == 128);

/// Non-POSIX, see <https://man7.org/linux/man-pages/man2/signalfd.2.html>.
///
/// With `fd` -1 creates a file descriptor that reads the signals of `mask`; with a signalfd
/// replaces its mask. Upon success, returns the descriptor; upon error, `-1` with errno set.
///
/// # Safety
/// `mask` is readable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn signalfd(fd: c_int, mask: *const sigset_t, flags: c_int) -> c_int {
    #[cfg(stafeto)]
    let made = {
        // SAFETY: the caller's promise.
        unsafe { crate::platform::sys::signalfd(fd, mask, flags) }
    };
    #[cfg(not(stafeto))]
    let made: Result<c_int, crate::error::Errno> = {
        let _ = (fd, mask, flags);
        Err(crate::error::Errno(crate::header::errno::ENOSYS))
    };
    made.or_minus_one_errno()
}
