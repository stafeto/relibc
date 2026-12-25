//! `sys_statvfs.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/sys_statvfs.h.html>.

use crate::{
    c_str::CStr,
    error::ResultExt,
    out::Out,
    platform::{
        Pal, Sys,
        types::{c_char, c_int, c_uint, c_ulong, fsblkcnt_t, fsfilcnt_t},
    },
};

/// Read-only file system (`f_flag`).
pub const ST_RDONLY: c_ulong = 1;
/// `setuid` and `setgid` bits are ignored (`f_flag`).
pub const ST_NOSUID: c_ulong = 2;

#[repr(C)]
#[derive(Default)]
pub struct statvfs {
    pub f_bsize: c_ulong,
    pub f_frsize: c_ulong,
    pub f_blocks: fsblkcnt_t,
    pub f_bfree: fsblkcnt_t,
    pub f_bavail: fsblkcnt_t,
    pub f_files: fsfilcnt_t,
    pub f_ffree: fsfilcnt_t,
    pub f_favail: fsfilcnt_t,
    pub f_fsid: c_ulong,
    pub f_flag: c_ulong,
    pub f_namemax: c_ulong,
    /// musl's `f_type` and the room after it (112 bytes in all).
    pub f_type: c_uint,
    pub __reserved: [c_int; 5],
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(core::mem::size_of::<statvfs>() == 112);

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fstatvfs.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn fstatvfs(fildes: c_int, buf: *mut statvfs) -> c_int {
    let buf = unsafe { Out::nonnull(buf) };
    Sys::fstatvfs(fildes, buf).map(|()| 0).or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fstatvfs.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn statvfs(file: *const c_char, buf: *mut statvfs) -> c_int {
    let file = unsafe { CStr::from_ptr(file) };
    let buf = unsafe { Out::nonnull(buf) };
    Sys::statvfs(file, buf).map(|()| 0).or_minus_one_errno()
}
