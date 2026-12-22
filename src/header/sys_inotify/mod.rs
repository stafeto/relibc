//! `sys/inotify.h` implementation. Non-POSIX (Linux), see
//! <https://www.man7.org/linux/man-pages/man7/inotify.7.html>. The system has no file
//! notification: every call fails with `ENOSYS`.

use crate::platform::types::{c_char, c_int, c_uint};

pub const IN_CLOEXEC: c_int = 0o2000000;
pub const IN_NONBLOCK: c_int = 0o4000;

pub const IN_ACCESS: u32 = 0x0000_0001;
pub const IN_MODIFY: u32 = 0x0000_0002;
pub const IN_ATTRIB: u32 = 0x0000_0004;
pub const IN_CLOSE_WRITE: u32 = 0x0000_0008;
pub const IN_CLOSE_NOWRITE: u32 = 0x0000_0010;
pub const IN_OPEN: u32 = 0x0000_0020;
pub const IN_MOVED_FROM: u32 = 0x0000_0040;
pub const IN_MOVED_TO: u32 = 0x0000_0080;
pub const IN_CREATE: u32 = 0x0000_0100;
pub const IN_DELETE: u32 = 0x0000_0200;
pub const IN_DELETE_SELF: u32 = 0x0000_0400;
pub const IN_MOVE_SELF: u32 = 0x0000_0800;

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
