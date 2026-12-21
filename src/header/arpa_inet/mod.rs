//! `arpa/inet.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/arpa_inet.h.html>.

use alloc::{format, string::String};
use core::{
    ptr, slice,
    str,
};

use crate::{
    c_str::CStr,
    header::{
        bits_arpainet::ntohl,
        errno::{EAFNOSUPPORT, ENOSPC},
        netinet_in::{INADDR_NONE, in_addr, in_addr_t},
        sys_socket::{
            constants::{AF_INET, AF_INET6},
            socklen_t,
        },
    },
    platform::{
        self,
        types::{c_char, c_int, c_void},
    },
    raw_cell::RawCell,
};

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/inet_addr.html>.
///
/// Converts the string pointed to by `cp`, in the standard IPv4 dotted
/// decimal notation, to an integer value suitable for use as an Internet
/// address.
///
/// # Deprecated
/// The `inet_addr()` function was marked obsolescent in the Open Group Base
/// Specifications Issue 8.
///
/// Applications should prefer `inet_pton()` over `inet_addr()` for the
/// following reasons:
/// - The return value from `inet_addr()` when converting 255.255.255.255 is
///   indistinguishable from an error.
/// - The `inet_pton()` function supports multiple address families.
/// - The alternative textual representations supported by `inet_addr()` (but
///   not `inet_pton()`) are often used maliciously to confuse or mislead
///   users (e.g, for phishing).
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_addr(cp: *const c_char) -> in_addr_t {
    let mut val: in_addr = in_addr { s_addr: 0 };

    if unsafe { inet_aton(cp, &raw mut val) } > 0 {
        val.s_addr
    } else {
        INADDR_NONE
    }
}

/// Non-POSIX, see <https://www.man7.org/linux/man-pages/man3/inet_aton.3.html>.
///
/// Converts the Internet host address `cp` from the IPv4 numbers-and-dots
/// notation into binary form (in network byte order) and stores it in the
/// structure that `inp` points to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_aton(cp: *const c_char, inp: *mut in_addr) -> c_int {
    let cp_cstr = unsafe { CStr::from_ptr(cp) };
    let parts = unsafe { str::from_utf8_unchecked(cp_cstr.to_bytes()).split('.') };
    let count = parts.clone().count();
    if count > 4 {
        return 0;
    }
    let mut result = 0;
    let mut parts_iter = parts.peekable();
    let mut index = 0u32;
    while index < 4
        && let Some(part) = parts_iter.next()
    {
        if let Ok(parsed_value) = {
            if let Some(hex_or_oct) = part.strip_prefix('0')
                && part.len() > 1
            {
                match hex_or_oct.bytes().next() {
                    Some(b'x' | b'X') => u32::from_str_radix(&hex_or_oct[1..], 16),
                    // While it is true that C2Y accepts 0o and 0O as octal prefixes, C17 doesn't
                    // The POSIX spec defers to C17
                    // see https://pubs.opengroup.org/onlinepubs/9799919799/functions/inet_addr.html
                    _ => u32::from_str_radix(hex_or_oct, 8),
                }
            } else {
                part.parse::<u32>()
            }
        } {
            if parts_iter.peek().is_some() {
                // this is not the last part
                if parsed_value > 0xff {
                    return 0;
                }
                result += parsed_value << (24 - index * 8);
            } else {
                // this is the last part
                if index > 0 && parsed_value >= 1 << (32 - index * 8) {
                    return 0;
                } else {
                    result += parsed_value;
                }
            }
        } else {
            return 0;
        }
        index += 1;
    }
    unsafe { (*inp.cast::<in_addr>()).s_addr = result.to_be() };
    1
}

/// See <https://pubs.opengroup.org/onlinepubs/7908799/xns/inet_lnaof.html>.
///
/// Takes an Internet host address specified by `in` and extracts the local
/// network address part, in host byte order.
///
/// # Deprecation
/// The `inet_lnaof()` function was specified in Networking Services Issue 5,
/// but not in the Open Group Base Specifications Issue 6 and later.
#[deprecated]
#[unsafe(no_mangle)]
pub extern "C" fn inet_lnaof(r#in: in_addr) -> in_addr_t {
    if r#in.s_addr >> 24 < 128 {
        r#in.s_addr & 0xff_ffff
    } else if r#in.s_addr >> 24 < 192 {
        r#in.s_addr & 0xffff
    } else {
        r#in.s_addr & 0xff
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/7908799/xns/inet_makeaddr.html>.
///
/// Takes the Internet network number specified by `net` and the local network
/// address specified by `lna`, both in host byte order, and constructs an
/// Internet address from them.
///
/// # Deprecation
/// The `inet_makeaddr()` function was specified in Networking Services Issue
/// 5, but not in the Open Group Base Specifications Issue 6 and later.
#[deprecated]
#[unsafe(no_mangle)]
pub extern "C" fn inet_makeaddr(net: in_addr_t, lna: in_addr_t) -> in_addr {
    let mut output: in_addr = in_addr { s_addr: 0 };

    if net < 256 {
        output.s_addr = lna | net << 24;
    } else if net < 65536 {
        output.s_addr = lna | net << 16;
    } else {
        output.s_addr = lna | net << 8;
    }

    output
}

/// See <https://pubs.opengroup.org/onlinepubs/7908799/xns/inet_netof.html>.
///
/// Takes an Internet host address specified by `in` and extracts the network
/// number part, in host byte order.
///
/// # Deprecation
/// The `inet_netof()` function was specified in Networking Services Issue 5,
/// but not in the Open Group Base Specifications Issue 6 and later.
#[deprecated]
#[unsafe(no_mangle)]
pub extern "C" fn inet_netof(r#in: in_addr) -> in_addr_t {
    if r#in.s_addr >> 24 < 128 {
        r#in.s_addr & 0xff_ffff
    } else if r#in.s_addr >> 24 < 192 {
        r#in.s_addr & 0xffff
    } else {
        r#in.s_addr & 0xff
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/7908799/xns/inet_network.html>.
///
/// Converts the string pointed to by `cp`, in the Internet standard dot
/// notation, to an integer value suitable for use as an Internet network
/// number.
///
/// # Deprecation
/// The `inet_network()` function was specified in Networking Services Issue 5,
/// but not in the Open Group Base Specifications Issue 6 and later.
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_network(cp: *const c_char) -> in_addr_t {
    ntohl(unsafe {
        #[expect(deprecated)]
        inet_addr(cp)
    })
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/inet_addr.html>.
///
/// Converts the Internet host address specified by `in` to a string in the
/// Internet standard dot notation.
///
/// # Deprecation
/// The `inet_ntoa()` function was marked obsolescent in the Open Group Base
/// Specifications Issue 8.
///
/// Applications should prefer `inet_ntop()` over `inet_ntoa()` as it supports
/// multiple address families and is thread-safe.
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_ntoa(r#in: in_addr) -> *mut c_char {
    static NTOA_ADDR: RawCell<[c_char; 16]> = RawCell::new([0; 16]);

    unsafe {
        let ptr = inet_ntop(
            AF_INET,
            ptr::from_ref::<in_addr>(&r#in).cast::<c_void>(),
            NTOA_ADDR.unsafe_mut().as_mut_ptr(),
            socklen_t::try_from(NTOA_ADDR.unsafe_ref().len()).expect("len within bounds"),
        );
        // Mutable pointer is required, inet_ntop returns destination as const pointer
        ptr.cast_mut()
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/inet_ntop.html>.
///
/// Converts a numeric address into a text string suitable for presentation.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_ntop(
    af: c_int,
    src: *const c_void,
    dst: *mut c_char,
    size: socklen_t,
) -> *const c_char {
    let text = if af == AF_INET {
        let a = unsafe { slice::from_raw_parts(src.cast::<u8>(), 4) };
        format!("{}.{}.{}.{}", a[0], a[1], a[2], a[3])
    } else if af == AF_INET6 {
        let a = unsafe { slice::from_raw_parts(src.cast::<u8>(), 16) };
        ntop6(a)
    } else {
        platform::ERRNO.set(EAFNOSUPPORT);
        return ptr::null();
    };
    if text.len() >= size as usize {
        platform::ERRNO.set(ENOSPC);
        return ptr::null();
    }
    unsafe {
        ptr::copy_nonoverlapping(text.as_ptr(), dst.cast::<u8>(), text.len());
        *dst.add(text.len()) = 0;
    }
    dst
}

/// The text of an IPv6 address: eight groups of hexadecimal digits, the
/// longest run of zero groups (two or more) as `::`, and a dotted tail for
/// an IPv4-mapped address.
fn ntop6(a: &[u8]) -> String {
    let group = |i: usize| u16::from(a[2 * i]) << 8 | u16::from(a[2 * i + 1]);
    let mut text = if a[..10].iter().all(|&b| b == 0) && a[10] == 0xff && a[11] == 0xff {
        format!(
            "{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{}.{}.{}.{}",
            group(0),
            group(1),
            group(2),
            group(3),
            group(4),
            group(5),
            a[12],
            a[13],
            a[14],
            a[15]
        )
    } else {
        format!(
            "{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}:{:x}",
            group(0),
            group(1),
            group(2),
            group(3),
            group(4),
            group(5),
            group(6),
            group(7)
        )
    }
    .into_bytes();
    // Replace the longest match of (^0|:)[:0]{2,} by "::".
    let (mut best, mut max) = (0, 2);
    for i in 0..text.len() {
        if i != 0 && text[i] != b':' {
            continue;
        }
        let run = text[i..].iter().take_while(|&&b| b == b':' || b == b'0').count();
        if run > max {
            best = i;
            max = run;
        }
    }
    if max > 3 {
        text[best] = b':';
        text[best + 1] = b':';
        text.drain(best + 2..best + max);
    }
    String::from_utf8(text).unwrap_or_default()
}

/// Reads the byte at `i` of the NUL-terminated string `s`.
unsafe fn at(s: *const u8, i: usize) -> u8 {
    unsafe { *s.add(i) }
}

/// Four decimal fields of one to three digits, without a leading zero
/// and up to 255; nothing after the last field.
unsafe fn pton4(mut s: *const u8, out: &mut [u8]) -> bool {
    let mut octets = [0u8; 4];
    for i in 0..4 {
        let mut v = 0u32;
        let mut j = 0;
        while j < 3 && unsafe { at(s, j) }.is_ascii_digit() {
            v = 10 * v + u32::from(unsafe { at(s, j) } - b'0');
            j += 1;
        }
        if j == 0 || (j > 1 && unsafe { at(s, 0) } == b'0') || v > 255 {
            return false;
        }
        octets[i] = v as u8;
        let end = unsafe { at(s, j) };
        if end == 0 && i == 3 {
            out.copy_from_slice(&octets);
            return true;
        }
        if end != b'.' {
            return false;
        }
        s = unsafe { s.add(j + 1) };
    }
    false
}

/// Groups of one to four hexadecimal digits split by single colons, one
/// `::` that stands for the missing zero groups, and an optional dotted
/// IPv4 address for the last two groups.
unsafe fn pton6(mut s: *const u8, out: &mut [u8]) -> bool {
    let mut ip = [0u16; 8];
    let mut brk: isize = -1;
    let mut need_v4 = false;
    if unsafe { at(s, 0) } == b':' {
        s = unsafe { s.add(1) };
        if unsafe { at(s, 0) } != b':' {
            return false;
        }
    }
    let mut i: usize = 0;
    loop {
        if unsafe { at(s, 0) } == b':' && brk < 0 {
            brk = i as isize;
            ip[i & 7] = 0;
            s = unsafe { s.add(1) };
            if unsafe { at(s, 0) } == 0 {
                break;
            }
            if i == 7 {
                return false;
            }
            i += 1;
            continue;
        }
        let mut v = 0u32;
        let mut j = 0;
        while j < 4
            && let Some(d) = char::from(unsafe { at(s, j) }).to_digit(16)
        {
            v = 16 * v + d;
            j += 1;
        }
        if j == 0 {
            return false;
        }
        ip[i & 7] = v as u16;
        let end = unsafe { at(s, j) };
        if end == 0 && (brk >= 0 || i == 7) {
            break;
        }
        if i == 7 {
            return false;
        }
        if end != b':' {
            if end != b'.' || (i < 6 && brk < 0) {
                return false;
            }
            need_v4 = true;
            i += 1;
            ip[i & 7] = 0;
            break;
        }
        s = unsafe { s.add(j + 1) };
        i += 1;
    }
    if brk >= 0 {
        let brk = brk as usize;
        let tail = i + 1 - brk;
        ip.copy_within(brk..brk + tail, brk + 7 - i);
        for slot in &mut ip[brk..brk + 7 - i] {
            *slot = 0;
        }
    }
    for (j, w) in ip.iter().enumerate() {
        out[2 * j] = (w >> 8) as u8;
        out[2 * j + 1] = *w as u8;
    }
    if need_v4 {
        return unsafe { pton4(s, &mut out[12..]) };
    }
    true
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/inet_ntop.html>.
///
/// Converts an address in its standard text presentation form into its
/// numeric binary form.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn inet_pton(af: c_int, src: *const c_char, dst: *mut c_void) -> c_int {
    if af == AF_INET {
        let out = unsafe { slice::from_raw_parts_mut(dst.cast::<u8>(), 4) };
        return unsafe { pton4(src.cast::<u8>(), out) } as c_int;
    }
    if af == AF_INET6 {
        let out = unsafe { slice::from_raw_parts_mut(dst.cast::<u8>(), 16) };
        return unsafe { pton6(src.cast::<u8>(), out) } as c_int;
    }
    platform::ERRNO.set(EAFNOSUPPORT);
    -1
}
