//! `sys/inotify.h` implementation. Non-POSIX (Linux), see
//! <https://www.man7.org/linux/man-pages/man7/inotify.7.html>. The system has no file
//! notification: every call fails with `ENOSYS`.

use crate::platform::types::{c_char, c_int, c_uint};

pub const IN_CLOEXEC: c_int = 0o2000000;
pub const IN_NONBLOCK: c_int = 0o4000;

/// cbindgen:ignore
pub const IN_ACCESS: u32 = 0x0000_0001;
/// cbindgen:ignore
pub const IN_MODIFY: u32 = 0x0000_0002;
/// cbindgen:ignore
pub const IN_ATTRIB: u32 = 0x0000_0004;
/// cbindgen:ignore
pub const IN_CLOSE_WRITE: u32 = 0x0000_0008;
/// cbindgen:ignore
pub const IN_CLOSE_NOWRITE: u32 = 0x0000_0010;
/// cbindgen:ignore
pub const IN_OPEN: u32 = 0x0000_0020;
/// cbindgen:ignore
pub const IN_MOVED_FROM: u32 = 0x0000_0040;
/// cbindgen:ignore
pub const IN_MOVED_TO: u32 = 0x0000_0080;
/// cbindgen:ignore
pub const IN_CREATE: u32 = 0x0000_0100;
/// cbindgen:ignore
pub const IN_DELETE: u32 = 0x0000_0200;
/// cbindgen:ignore
pub const IN_DELETE_SELF: u32 = 0x0000_0400;
/// cbindgen:ignore
pub const IN_MOVE_SELF: u32 = 0x0000_0800;
/// cbindgen:ignore
pub const IN_ALL_EVENTS: u32 = 0x0000_0fff;
/// cbindgen:ignore
pub const IN_UNMOUNT: u32 = 0x0000_2000;
/// cbindgen:ignore
pub const IN_Q_OVERFLOW: u32 = 0x0000_4000;
/// cbindgen:ignore
pub const IN_IGNORED: u32 = 0x0000_8000;
/// cbindgen:ignore
pub const IN_ONLYDIR: u32 = 0x0100_0000;
/// cbindgen:ignore
pub const IN_DONT_FOLLOW: u32 = 0x0200_0000;
/// cbindgen:ignore
pub const IN_EXCL_UNLINK: u32 = 0x0400_0000;
/// cbindgen:ignore
pub const IN_MASK_CREATE: u32 = 0x1000_0000;
/// cbindgen:ignore
pub const IN_MASK_ADD: u32 = 0x2000_0000;
/// cbindgen:ignore
pub const IN_ISDIR: u32 = 0x4000_0000;
/// cbindgen:ignore
pub const IN_ONESHOT: u32 = 0x8000_0000;

/// See <https://www.man7.org/linux/man-pages/man7/inotify.7.html>.
/// cbindgen:ignore
#[repr(C)]
pub struct inotify_event {
    pub wd: c_int,
    pub mask: u32,
    pub cookie: u32,
    pub len: u32,
    pub name: [c_char; 0],
}

fn unsupported() -> c_int {
    crate::platform::ERRNO.set(crate::header::errno::ENOSYS);
    -1
}

#[unsafe(no_mangle)]
pub extern "C" fn inotify_init() -> c_int {
    unsupported()
}

#[unsafe(no_mangle)]
pub extern "C" fn inotify_init1(_flags: c_int) -> c_int {
    unsupported()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn inotify_add_watch(_fd: c_int, _path: *const c_char, _mask: u32) -> c_int {
    unsupported()
}

#[unsafe(no_mangle)]
pub extern "C" fn inotify_rm_watch(_fd: c_int, _wd: c_int) -> c_int {
    let _: c_uint = 0;
    unsupported()
}
