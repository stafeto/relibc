// `strptime` implementation.
//
// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/strptime.html>.

use crate::header::time::{localtime_r, time_t, tm};
use core::{
    ffi::{c_char, c_int},
    ptr,
};

/// cbindgen:ignore
const SHORT_DAYS: [&[u8]; 7] = [b"Sun", b"Mon", b"Tue", b"Wed", b"Thu", b"Fri", b"Sat"];
/// cbindgen:ignore
const LONG_DAYS: [&[u8]; 7] = [
    b"Sunday",
    b"Monday",
    b"Tuesday",
    b"Wednesday",
    b"Thursday",
    b"Friday",
    b"Saturday",
];
/// cbindgen:ignore
const SHORT_MONTHS: [&[u8]; 12] = [
    b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
];
/// cbindgen:ignore
const LONG_MONTHS: [&[u8]; 12] = [
    b"January",
    b"February",
    b"March",
    b"April",
    b"May",
    b"June",
    b"July",
    b"August",
    b"September",
    b"October",
    b"November",
    b"December",
];

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/strptime.html>.
///
/// Reads `buf` by `format` in the C locale. White space of the format
/// matches any white space of the input, and the numeric and name
/// conversions skip the white space before them. `%y` and `%C` combine as
/// POSIX tells; `%z`, `%Z` and `%s` follow glibc.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strptime(
    buf: *const c_char,
    format: *const c_char,
    tm: *mut tm,
) -> *mut c_char {
    if buf.is_null() || format.is_null() || tm.is_null() {
        return ptr::null_mut();
    }
    let mut s = buf.cast::<u8>();
    let mut f = format.cast::<u8>();
    let tm = unsafe { &mut *tm };
    match unsafe { parse(&mut s, &mut f, tm) } {
        true => s.cast_mut().cast::<c_char>(),
        false => ptr::null_mut(),
    }
}

fn at(p: *const u8, i: usize) -> u8 {
    unsafe { *p.add(i) }
}

fn skip_space(s: &mut *const u8) {
    while at(*s, 0) != 0 && at(*s, 0).is_ascii_whitespace() {
        *s = unsafe { s.add(1) };
    }
}

fn digits(s: &mut *const u8, max: usize) -> Option<i64> {
    skip_space(s);
    if !at(*s, 0).is_ascii_digit() {
        return None;
    }
    let mut value = 0i64;
    let mut n = 0;
    while n < max && at(*s, 0).is_ascii_digit() {
        value = value.saturating_mul(10).saturating_add(i64::from(at(*s, 0) - b'0'));
        *s = unsafe { s.add(1) };
        n += 1;
    }
    Some(value)
}

/// A number of `min` to `min + range - 1`, as many digits as the largest
/// value has.
fn ranged(s: &mut *const u8, min: i64, range: i64) -> Option<c_int> {
    let mut limit = min + range - 1;
    let mut max = 0;
    while limit > 0 {
        max += 1;
        limit /= 10;
    }
    let value = digits(s, max.max(1))?;
    if value < min || value >= min + range {
        return None;
    }
    c_int::try_from(value).ok()
}

/// Matches a name of `full` or `short` (the full names first) without
/// regard to case; gives its index.
fn name(s: &mut *const u8, full: &[&[u8]], short: &[&[u8]]) -> Option<c_int> {
    skip_space(s);
    for list in [full, short] {
        for (i, name) in list.iter().enumerate() {
            if (0..name.len()).all(|k| at(*s, k).eq_ignore_ascii_case(&name[k])) {
                *s = unsafe { s.add(name.len()) };
                return Some(i as c_int);
            }
        }
    }
    None
}

/// Applies the format `sub` (a byte string without NUL) to the input.
unsafe fn sub(s: &mut *const u8, sub: &'static [u8], tm: &mut tm, century: &mut Century) -> bool {
    let mut f = sub.as_ptr();
    unsafe { parse_with(s, &mut f, tm, century, sub.len()) }
}

#[derive(Default)]
struct Century {
    /// 1 when %y was read, 2 when %C was read, 0 when neither or %Y.
    want: u8,
    century: c_int,
    relyear: c_int,
}

unsafe fn parse(s: &mut *const u8, f: &mut *const u8, tm: &mut tm) -> bool {
    let mut century = Century::default();
    if !unsafe { parse_with(s, f, tm, &mut century, usize::MAX) } {
        return false;
    }
    if century.want != 0 {
        tm.tm_year = century.relyear;
        if century.want & 2 != 0 {
            tm.tm_year += century.century * 100 - 1900;
        } else if tm.tm_year <= 68 {
            tm.tm_year += 100;
        }
    }
    true
}

/// Reads the format at `f` (to its NUL or after `limit` bytes).
unsafe fn parse_with(
    s: &mut *const u8,
    f: &mut *const u8,
    tm: &mut tm,
    century: &mut Century,
    limit: usize,
) -> bool {
    let start = *f;
    loop {
        let used = unsafe { f.offset_from(start) } as usize;
        if used >= limit || at(*f, 0) == 0 {
            return true;
        }
        let c = at(*f, 0);
        *f = unsafe { f.add(1) };
        if c != b'%' {
            if c.is_ascii_whitespace() {
                skip_space(s);
            } else if at(*s, 0) != c {
                return false;
            } else {
                *s = unsafe { s.add(1) };
            }
            continue;
        }
        // Flags and a width of POSIX 2024 are read and ignored, as are the
        // E and O modifiers.
        if at(*f, 0) == b'+' {
            *f = unsafe { f.add(1) };
        }
        let mut width: Option<usize> = None;
        while at(*f, 0).is_ascii_digit() {
            let digit = usize::from(at(*f, 0) - b'0');
            width = Some(width.unwrap_or(0).saturating_mul(10).saturating_add(digit));
            *f = unsafe { f.add(1) };
        }
        if matches!(at(*f, 0), b'E' | b'O') {
            *f = unsafe { f.add(1) };
        }
        let spec = at(*f, 0);
        if spec == 0 {
            return false;
        }
        *f = unsafe { f.add(1) };
        let ok = match spec {
            b'a' | b'A' => name(s, &LONG_DAYS, &SHORT_DAYS).map(|v| tm.tm_wday = v).is_some(),
            b'b' | b'B' | b'h' => {
                name(s, &LONG_MONTHS, &SHORT_MONTHS).map(|v| tm.tm_mon = v).is_some()
            }
            b'c' => unsafe { sub(s, b"%a %b %e %T %Y", tm, century) },
            b'C' => digits(s, width.unwrap_or(2)).is_some_and(|v| {
                century.century = v as c_int;
                century.want |= 2;
                true
            }),
            b'd' | b'e' => ranged(s, 1, 31).map(|v| tm.tm_mday = v).is_some(),
            b'D' => unsafe { sub(s, b"%m/%d/%y", tm, century) },
            b'F' => unsafe { sub(s, b"%Y-%m-%d", tm, century) },
            b'H' => ranged(s, 0, 24).map(|v| tm.tm_hour = v).is_some(),
            b'I' => ranged(s, 1, 12).map(|v| tm.tm_hour = v).is_some(),
            b'j' => ranged(s, 1, 366).map(|v| tm.tm_yday = v - 1).is_some(),
            b'm' => ranged(s, 1, 12).map(|v| tm.tm_mon = v - 1).is_some(),
            b'M' => ranged(s, 0, 60).map(|v| tm.tm_min = v).is_some(),
            b'n' | b't' => {
                skip_space(s);
                true
            }
            b'p' | b'P' => {
                skip_space(s);
                let word = [at(*s, 0).to_ascii_uppercase(), at(*s, 1).to_ascii_uppercase()];
                if word == *b"AM" {
                    tm.tm_hour %= 12;
                } else if word == *b"PM" {
                    tm.tm_hour = tm.tm_hour % 12 + 12;
                } else {
                    return false;
                }
                *s = unsafe { s.add(2) };
                true
            }
            b'r' => unsafe { sub(s, b"%I:%M:%S %p", tm, century) },
            b'R' => unsafe { sub(s, b"%H:%M", tm, century) },
            b'S' => ranged(s, 0, 61).map(|v| tm.tm_sec = v).is_some(),
            b's' => {
                skip_space(s);
                let neg = at(*s, 0) == b'-';
                if neg || at(*s, 0) == b'+' {
                    *s = unsafe { s.add(1) };
                }
                match digits(s, 19) {
                    Some(v) => {
                        let secs: time_t = if neg { -v } else { v };
                        !unsafe { localtime_r(&secs, tm) }.is_null()
                    }
                    None => false,
                }
            }
            b'T' | b'X' => unsafe { sub(s, b"%H:%M:%S", tm, century) },
            b'u' => ranged(s, 1, 7).map(|v| tm.tm_wday = v % 7).is_some(),
            b'U' | b'W' | b'V' => ranged(s, 0, 54).is_some(),
            b'g' => digits(s, 2).is_some(),
            b'G' => digits(s, 4).is_some(),
            b'w' => ranged(s, 0, 7).map(|v| tm.tm_wday = v).is_some(),
            b'x' => unsafe { sub(s, b"%y-%m-%d", tm, century) },
            b'y' => digits(s, 2).is_some_and(|v| {
                century.relyear = v as c_int;
                century.want |= 1;
                true
            }),
            b'Y' => {
                skip_space(s);
                let neg = at(*s, 0) == b'-';
                if neg || at(*s, 0) == b'+' {
                    *s = unsafe { s.add(1) };
                }
                digits(s, width.unwrap_or(4)).is_some_and(|v| {
                    let v = if neg { -v } else { v };
                    tm.tm_year = (v - 1900) as c_int;
                    century.want = 0;
                    true
                })
            }
            b'z' => offset(s, tm),
            b'Z' => {
                while at(*s, 0).is_ascii_alphabetic() {
                    *s = unsafe { s.add(1) };
                }
                true
            }
            b'%' => {
                if at(*s, 0) == b'%' {
                    *s = unsafe { s.add(1) };
                    true
                } else {
                    false
                }
            }
            _ => false,
        };
        if !ok {
            return false;
        }
    }
}

/// `Z`, or a sign and `hh`, `hhmm` or `hh:mm`; sets tm_gmtoff.
fn offset(s: &mut *const u8, tm: &mut tm) -> bool {
    skip_space(s);
    if at(*s, 0) == b'Z' {
        *s = unsafe { s.add(1) };
        tm.tm_gmtoff = 0;
        return true;
    }
    let neg = match at(*s, 0) {
        b'+' => false,
        b'-' => true,
        _ => return false,
    };
    *s = unsafe { s.add(1) };
    let Some(hours) = digits(s, 2) else {
        return false;
    };
    if hours > 14 {
        return false;
    }
    let mut minutes = 0;
    let mut look = *s;
    if at(look, 0) == b':' {
        look = unsafe { look.add(1) };
    }
    if at(look, 0).is_ascii_digit() && at(look, 1).is_ascii_digit() {
        minutes = i64::from(at(look, 0) - b'0') * 10 + i64::from(at(look, 1) - b'0');
        if minutes > 59 {
            return false;
        }
        *s = unsafe { look.add(2) };
    }
    let total = hours * 3600 + minutes * 60;
    tm.tm_gmtoff = if neg { -total } else { total } as _;
    true
}
