//! `sys/mman.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/sys_mman.h.html>.

use crate::{
    c_str::{CStr, CString},
    error::{Errno, ResultExt},
    header::{errno, fcntl, unistd},
    platform::{
        ERRNO, Pal, Sys,
        types::{c_char, c_int, c_uint, c_void, mode_t, off_t, size_t},
    },
};

pub use self::sys::*;

#[cfg(target_os = "linux")]
#[path = "linux.rs"]
pub mod sys;

#[cfg(target_os = "redox")]
#[path = "redox.rs"]
pub mod sys;

pub const MADV_NORMAL: c_int = 0;
pub const MADV_RANDOM: c_int = 1;
pub const MADV_SEQUENTIAL: c_int = 2;
pub const MADV_WILLNEED: c_int = 3;
pub const MADV_DONTNEED: c_int = 4;

pub const MAP_SHARED: c_int = 0x0001;
pub const MAP_PRIVATE: c_int = 0x0002;
pub const MAP_TYPE: c_int = 0x000F;
pub const MAP_ANON: c_int = 0x0020;
pub const MAP_ANONYMOUS: c_int = MAP_ANON;
pub const MAP_STACK: c_int = 0x20000;
/// cbindgen:ignore
pub const MAP_FAILED: *mut c_void = usize::wrapping_neg(1) as *mut c_void;

pub const MREMAP_MAYMOVE: c_int = 1;

pub const MS_ASYNC: c_int = 0x0001;
pub const MS_INVALIDATE: c_int = 0x0002;
pub const MS_SYNC: c_int = 0x0004;

pub const POSIX_TYPED_MEM_ALLOCATE: c_int = 0x01;
pub const POSIX_TYPED_MEM_ALLOCATE_CONTIG: c_int = 0x02;
pub const POSIX_TYPED_MEM_MAP_ALLOCATABLE: c_int = 0x04;

/// `memfd_create` flags (Linux's values).
///
/// Set `FD_CLOEXEC` on the new descriptor.
/// cbindgen:ignore
pub const MFD_CLOEXEC: c_uint = 0x0001;
/// Allow seals to be put on the file with `fcntl` `F_ADD_SEALS`.
/// cbindgen:ignore
pub const MFD_ALLOW_SEALING: c_uint = 0x0002;
/// Huge pages; the stafeto platform refuses it with `EINVAL`.
/// cbindgen:ignore
pub const MFD_HUGETLB: c_uint = 0x0004;
/// The file cannot be made executable, and `F_SEAL_EXEC` is set (implies `MFD_ALLOW_SEALING`).
pub const MFD_NOEXEC_SEAL: c_uint = 0x0008;
/// The file may be made executable.
pub const MFD_EXEC: c_uint = 0x0010;

pub const MCL_CURRENT: c_int = 1;
pub const MCL_FUTURE: c_int = 2;

pub const POSIX_MADV_NORMAL: c_int = 0;
pub const POSIX_MADV_RANDOM: c_int = 1;
pub const POSIX_MADV_SEQUENTIAL: c_int = 2;
pub const POSIX_MADV_WILLNEED: c_int = 3;
pub const POSIX_MADV_WONTNEED: c_int = 4;
pub const POSIX_MADV_DONTNEED: c_int = 4;

/// Non-POSIX, see <https://man7.org/linux/man-pages/man2/memfd_create.2.html>.
///
/// Creates an anonymous file of size 0 in memory and returns a descriptor for it. `name` is
/// only a label (at most 249 bytes). Upon error, returns `-1` with errno set.
///
/// # Safety
/// `name` is a terminated string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memfd_create(name: *const c_char, flags: c_uint) -> c_int {
    #[cfg(stafeto)]
    let made = unsafe { crate::platform::sys::memfd_create(name, flags as c_int) };
    #[cfg(not(stafeto))]
    let made: Result<c_int, Errno> = {
        let _ = (name, flags);
        Err(Errno(errno::ENOSYS))
    };
    made.or_minus_one_errno()
}

/// Non-POSIX, see <https://www.man7.org/linux/man-pages/man2/madvise.2.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn madvise(addr: *mut c_void, len: size_t, flags: c_int) -> c_int {
    unsafe { Sys::madvise(addr, len, flags) }
        .map(|()| 0)
        .or_minus_one_errno()
}

/// POSIX, see <https://pubs.opengroup.org/onlinepubs/9799919799/functions/posix_madvise.html>
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_madvise(addr: *mut c_void, len: size_t, advice: c_int) -> c_int {
    if ![
        POSIX_MADV_NORMAL,
        POSIX_MADV_RANDOM,
        POSIX_MADV_SEQUENTIAL,
        POSIX_MADV_WILLNEED,
        POSIX_MADV_WONTNEED,
    ]
    .contains(&advice)
    {
        return errno::EINVAL;
    }

    match unsafe { Sys::madvise(addr, len, advice) } {
        Ok(()) => 0,
        Err(e) => e.0,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mlock.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mlock(addr: *const c_void, len: size_t) -> c_int {
    unsafe { Sys::mlock(addr, len) }
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mlockall.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mlockall(flags: c_int) -> c_int {
    unsafe { Sys::mlockall(flags) }
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mmap.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mmap(
    addr: *mut c_void,
    len: size_t,
    prot: c_int,
    flags: c_int,
    fildes: c_int,
    off: off_t,
) -> *mut c_void {
    match unsafe { Sys::mmap(addr, len, prot, flags, fildes, off) } {
        Ok(ptr) => ptr,
        Err(Errno(errno)) => {
            ERRNO.set(errno);
            MAP_FAILED
        }
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mprotect.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mprotect(addr: *mut c_void, len: size_t, prot: c_int) -> c_int {
    unsafe { Sys::mprotect(addr, len, prot) }
        .map(|()| 0)
        .or_minus_one_errno()
}

/// Non-POSIX, see <https://www.man7.org/linux/man-pages/man2/mremap.2.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mremap(
    old_address: *mut c_void,
    old_size: size_t,
    new_size: size_t,
    flags: c_int,
    mut __valist: ...
) -> *mut c_void {
    let new_address = unsafe { __valist.next_arg::<*mut c_void>() };
    match unsafe { Sys::mremap(old_address, old_size, new_size, flags, new_address) } {
        Ok(ptr) => ptr,
        Err(Errno(errno)) => {
            ERRNO.set(errno);
            MAP_FAILED
        }
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/msync.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn msync(addr: *mut c_void, len: size_t, flags: c_int) -> c_int {
    unsafe { Sys::msync(addr, len, flags) }
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mlock.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn munlock(addr: *const c_void, len: size_t) -> c_int {
    unsafe { Sys::munlock(addr, len) }
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mlockall.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn munlockall() -> c_int {
    unsafe { Sys::munlockall() }
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/munmap.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn munmap(addr: *mut c_void, len: size_t) -> c_int {
    unsafe { Sys::munmap(addr, len) }
        .map(|()| 0)
        .or_minus_one_errno()
}

#[cfg(target_os = "linux")]
static SHM_PATH: &[u8] = b"/dev/shm/";

#[cfg(target_os = "redox")]
static SHM_PATH: &[u8] = b"/scheme/shm/";

unsafe fn shm_path(name: *const c_char) -> CString {
    let name_c = unsafe { CStr::from_ptr(name) };

    let mut path = SHM_PATH.to_vec();

    let mut skip_slash = true;
    for &b in name_c.to_bytes() {
        if skip_slash {
            if b == b'/' {
                continue;
            } else {
                skip_slash = false;
            }
        }
        path.push(b);
    }

    unsafe { CString::from_vec_unchecked(path) }
}

/// Whether `name` is a name of the objects of shared memory: after its
/// leading slashes one component that is not empty, "." or "..".
unsafe fn shm_name_ok(name: *const c_char) -> bool {
    let bytes = unsafe { CStr::from_ptr(name) }.to_bytes();
    let rest = &bytes[bytes.iter().take_while(|&&b| b == b'/').count()..];
    !rest.is_empty() && rest != b"." && rest != b".."
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/shm_open.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_open(name: *const c_char, oflag: c_int, mode: mode_t) -> c_int {
    if !unsafe { shm_name_ok(name) } {
        ERRNO.set(errno::EINVAL);
        return -1;
    }
    let path = unsafe { shm_path(name) };
    // The descriptor is closed on exec (POSIX).
    // shm_open is not a cancellation point: the open inside it must not act
    // on a pending request (musl disables cancellation around it too).
    #[cfg(stafeto)]
    let state = crate::pthread::set_cancel_state(crate::header::pthread::PTHREAD_CANCEL_DISABLE);
    let fd = unsafe { fcntl::open(path.as_ptr(), oflag | fcntl::O_CLOEXEC, mode) };
    #[cfg(stafeto)]
    if let Ok(old) = state {
        let _ = crate::pthread::set_cancel_state(old);
    }
    fd
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/shm_unlink.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn shm_unlink(name: *const c_char) -> c_int {
    if !unsafe { shm_name_ok(name) } {
        ERRNO.set(errno::EINVAL);
        return -1;
    }
    let path = unsafe { shm_path(name) };
    let status = unsafe { unistd::unlink(path.as_ptr()) };
    // The directory of the objects has the sticky bit: a user that does not
    // own the object is refused by EPERM, which this call says EACCES.
    if status == -1 && ERRNO.get() == errno::EPERM {
        ERRNO.set(errno::EACCES);
    }
    status
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/sys_mman.h.html>.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
pub struct posix_typed_mem_info {
    pub posix_tmi_length: size_t,
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/posix_typed_mem_open.html>.
///
/// The system has no typed memory pool, so no name opens one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_typed_mem_open(
    name: *const c_char,
    oflag: c_int,
    tflag: c_int,
) -> c_int {
    let pools = POSIX_TYPED_MEM_ALLOCATE | POSIX_TYPED_MEM_ALLOCATE_CONTIG | POSIX_TYPED_MEM_MAP_ALLOCATABLE;
    if name.is_null() || tflag & !pools != 0 || tflag.count_ones() > 1 || oflag & !(fcntl::O_ACCMODE | fcntl::O_CLOEXEC) != 0 {
        ERRNO.set(errno::EINVAL);
    } else {
        ERRNO.set(errno::ENOENT);
    }
    -1
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/posix_typed_mem_get_info.html>.
///
/// No descriptor refers to a typed memory object: ENODEV for an open one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_typed_mem_get_info(
    fildes: c_int,
    info: *mut posix_typed_mem_info,
) -> c_int {
    let _ = info;
    match Sys::fcntl(fildes, fcntl::F_GETFD, 0) {
        Ok(_) => errno::ENODEV,
        Err(Errno(code)) => code,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/posix_mem_offset.html>.
///
/// No mapping of the process belongs to a typed memory object: EACCES.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_mem_offset(
    addr: *const c_void,
    len: size_t,
    off: *mut off_t,
    contig_len: *mut size_t,
    fildes: *mut c_int,
) -> c_int {
    let _ = (addr, off, contig_len, fildes);
    if len == 0 { errno::EINVAL } else { errno::EACCES }
}
