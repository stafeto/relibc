//! `sys/xattr.h` implementation. Non-POSIX (Linux), see
//! <https://www.man7.org/linux/man-pages/man7/xattr.7.html>. The file systems of the system
//! keep no extended attributes: every call fails with `ENOTSUP`.

use crate::platform::types::{c_char, c_int, c_void, size_t, ssize_t};

pub const XATTR_CREATE: c_int = 1;
pub const XATTR_REPLACE: c_int = 2;

#[unsafe(no_mangle)]
pub unsafe extern "C" fn getxattr(_path: *const c_char, _name: *const c_char, _value: *mut c_void, _size: size_t) -> ssize_t {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lgetxattr(_path: *const c_char, _name: *const c_char, _value: *mut c_void, _size: size_t) -> ssize_t {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fgetxattr(_fd: c_int, _name: *const c_char, _value: *mut c_void, _size: size_t) -> ssize_t {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn setxattr(_path: *const c_char, _name: *const c_char, _value: *const c_void, _size: size_t, _flags: c_int) -> c_int {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lsetxattr(_path: *const c_char, _name: *const c_char, _value: *const c_void, _size: size_t, _flags: c_int) -> c_int {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fsetxattr(_fd: c_int, _name: *const c_char, _value: *const c_void, _size: size_t, _flags: c_int) -> c_int {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn listxattr(_path: *const c_char, _list: *mut c_char, _size: size_t) -> ssize_t {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn llistxattr(_path: *const c_char, _list: *mut c_char, _size: size_t) -> ssize_t {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn flistxattr(_fd: c_int, _list: *mut c_char, _size: size_t) -> ssize_t {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn removexattr(_path: *const c_char, _name: *const c_char) -> c_int {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lremovexattr(_path: *const c_char, _name: *const c_char) -> c_int {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fremovexattr(_fd: c_int, _name: *const c_char) -> c_int {
    crate::platform::ERRNO.set(crate::header::errno::ENOTSUP);
    -1
}
