//! `resolv.h` implementation: the name functions of the resolver that need no state, and
//! the query functions, which fail (the lookups of this library go through `getaddrinfo`).
//!
//! Non-POSIX, see <https://www.man7.org/linux/man-pages/man3/resolver.3.html>.

use core::slice;

use crate::{
    header::netdb::{H_ERRNO, NO_RECOVERY},
    platform::types::{c_char, c_int, c_uchar},
};

/// Non-POSIX. Nothing is kept between queries: returns 0.
#[unsafe(no_mangle)]
pub extern "C" fn res_init() -> c_int {
    0
}

/// Non-POSIX. Fails: the lookups of this library go through `getaddrinfo`, and no raw answer
/// is kept. Sets `h_errno` to `NO_RECOVERY`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn res_query(
    _dname: *const c_char,
    _class: c_int,
    _type: c_int,
    _answer: *mut c_uchar,
    _anslen: c_int,
) -> c_int {
    H_ERRNO.set(NO_RECOVERY);
    -1
}

/// Non-POSIX. Fails as `res_query` does.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn res_search(
    _dname: *const c_char,
    _class: c_int,
    _type: c_int,
    _answer: *mut c_uchar,
    _anslen: c_int,
) -> c_int {
    H_ERRNO.set(NO_RECOVERY);
    -1
}

/// Non-POSIX. Fails as `res_query` does.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn res_send(
    _msg: *const c_uchar,
    _msglen: c_int,
    _answer: *mut c_uchar,
    _anslen: c_int,
) -> c_int {
    H_ERRNO.set(NO_RECOVERY);
    -1
}

/// Non-POSIX. The length of the (possibly compressed) name at `s`, or -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dn_skipname(s: *const c_uchar, end: *const c_uchar) -> c_int {
    let mut p = s;
    while p < end {
        let n = unsafe { *p };
        if n == 0 {
            return unsafe { p.offset_from(s) } as c_int + 1;
        } else if n >= 192 {
            if unsafe { p.add(1) } < end {
                return unsafe { p.offset_from(s) } as c_int + 2;
            }
            break;
        } else if (unsafe { end.offset_from(p) }) < n as isize + 1 {
            break;
        } else {
            p = unsafe { p.add(n as usize + 1) };
        }
    }
    -1
}

/// Non-POSIX. Expands the name at `src` of the message `base..end` into `dest` (`space`
/// bytes, at most 254 used) as dotted text; returns the bytes the name takes at `src`, or -1.
/// A compression pointer loop or a name that does not fit is -1.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn dn_expand(
    base: *const c_uchar,
    end: *const c_uchar,
    src: *const c_uchar,
    dest: *mut c_char,
    space: c_int,
) -> c_int {
    if src == end || space <= 0 {
        return -1;
    }
    let total = unsafe { end.offset_from(base) };
    let room = (space as usize).min(254);
    let out = unsafe { slice::from_raw_parts_mut(dest.cast::<u8>(), room) };
    let (mut p, mut at, mut len) = (src, 0usize, -1isize);
    // The counter of iterations stops a loop of pointers.
    let mut i = 0isize;
    while i < total {
        let b = unsafe { *p };
        if b & 0xc0 != 0 {
            if unsafe { p.add(1) } == end {
                return -1;
            }
            let j = (((b & 0x3f) as isize) << 8) | unsafe { *p.add(1) } as isize;
            if len < 0 {
                len = unsafe { p.add(2).offset_from(src) };
            }
            if j >= total {
                return -1;
            }
            p = unsafe { base.offset(j) };
        } else if b != 0 {
            if at != 0 {
                out[at] = b'.';
                at += 1;
                if at >= room {
                    return -1;
                }
            }
            let n = b as usize;
            p = unsafe { p.add(1) };
            if n as isize >= unsafe { end.offset_from(p) } || at + n >= room {
                return -1;
            }
            out[at..at + n].copy_from_slice(unsafe { slice::from_raw_parts(p, n) });
            at += n;
            p = unsafe { p.add(n) };
        } else {
            out[at] = 0;
            if len < 0 {
                len = unsafe { p.add(1).offset_from(src) };
            }
            return len as c_int;
        }
        i += 2;
    }
    -1
}
