// `strftime` implementation.
//
// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/strftime.html>.

use alloc::{format, string::String, vec::Vec};

use super::tm;
use crate::{
    c_str::CStr,
    platform::{
        WriteByte,
        types::{c_char, size_t},
    },
};

// We use the langinfo constants
use crate::header::langinfo::{
    ABDAY_1,
    ABMON_1,
    AM_STR,
    DAY_1,
    MON_1,
    PM_STR,
    // TODO : other constants if needed
    nl_item,
    nl_langinfo,
};

/// A helper that calls `nl_langinfo(item)` and converts the returned pointer
/// into a `&str`. If it fails or is null, returns an empty string "".
unsafe fn langinfo_to_str(item: nl_item) -> &'static str {
    use core::ffi::CStr;

    let ptr = unsafe { nl_langinfo(item) };
    if ptr.is_null() {
        return "";
    }
    unsafe { CStr::from_ptr(ptr) }.to_str().unwrap_or_default()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/strftime.html>.
///
/// Formats time data according to the given `format` string.
///
/// Use `langinfo` for locale-based day/month names,
/// but still hard-codes other aspects of the "C" locale (like numeric/date
/// formats) and ignores `%E` / `%O` variations. The flags `-`, `_` and `0`
/// choose the padding of a number; `+` and a width apply to `%C`, `%F`, `%G`
/// and `%Y`.
pub unsafe fn strftime<W: WriteByte>(w: &mut W, format: *const c_char, t: *const tm) -> size_t {
    let format = unsafe { CStr::from_ptr(format) }.to_bytes();
    let mut out = Vec::new();
    if !unsafe { format_into(&mut out, format, &*t) } {
        return 0;
    }
    for &byte in &out {
        if w.write_u8(byte).is_err() {
            return 0;
        }
    }
    out.len()
}

/// The text of a signed number: `pad` is `-` (none), `_` (spaces) or `0`.
fn number(val: i64, width: usize, pad: u8) -> String {
    match pad {
        b'-' => format!("{val}"),
        b'_' => format!("{val:width$}"),
        _ => format!("{val:0width$}"),
    }
}

fn name(item: nl_item, index: i32, count: i32) -> String {
    if (0..count).contains(&index) {
        String::from(unsafe { langinfo_to_str(item + index as usize) })
    } else {
        String::from("?")
    }
}

/// Seconds of a broken-down time read as UTC, without the limits of the
/// range of `time_t` for the year.
fn utc_seconds(t: &tm) -> i64 {
    let month0 = i64::from(t.tm_mon);
    let year = i64::from(t.tm_year) + 1900 + month0.div_euclid(12);
    let month = month0.rem_euclid(12) + 1;
    // Days from civil, counted from 1970-01-01 (H. Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468 + i64::from(t.tm_mday) - 1;
    days * 86400 + i64::from(t.tm_hour) * 3600 + i64::from(t.tm_min) * 60 + i64::from(t.tm_sec)
}

/// The text of one conversion `spec`, or `None` when it is unknown.
/// `pad` is the padding flag (0 when absent).
unsafe fn conversion(spec: u8, t: &tm, pad: u8) -> Option<String> {
    let num = |val: i64, width: usize, default: u8| {
        number(val, width, if pad != 0 { pad } else { default })
    };
    let year = i64::from(t.tm_year) + 1900;
    let hour12 = i64::from((t.tm_hour + 12 - 1).rem_euclid(12) + 1);
    Some(match spec {
        b'%' => String::from("%"),
        b'n' => String::from("\n"),
        b't' => String::from("\t"),
        b'a' => name(ABDAY_1, t.tm_wday, 7),
        b'A' => name(DAY_1, t.tm_wday, 7),
        b'b' | b'h' => name(ABMON_1, t.tm_mon, 12),
        b'B' => name(MON_1, t.tm_mon, 12),
        b'C' => num(year.div_euclid(100), 2, b'0'),
        b'c' => return format_string(b"%a %b %e %H:%M:%S %Y", t),
        b'D' | b'x' => return format_string(b"%m/%d/%y", t),
        b'd' => num(i64::from(t.tm_mday), 2, b'0'),
        b'e' => num(i64::from(t.tm_mday), 2, b'_'),
        b'F' => return format_string(b"%+4Y-%m-%d", t),
        b'G' | b'Y' => {
            let val = if spec == b'G' { iso_week(t).1 } else { year };
            if val >= 10000 {
                format!("+{val}")
            } else {
                num(val, 4, b'0')
            }
        }
        b'g' => num(iso_week(t).1.rem_euclid(100), 2, b'0'),
        b'H' => num(i64::from(t.tm_hour), 2, b'0'),
        b'I' => num(hour12, 2, b'0'),
        b'j' => num(i64::from(t.tm_yday) + 1, 3, b'0'),
        b'k' => num(i64::from(t.tm_hour), 2, b'_'),
        b'l' => num(hour12, 2, b'_'),
        b'm' => num(i64::from(t.tm_mon) + 1, 2, b'0'),
        b'M' => num(i64::from(t.tm_min), 2, b'0'),
        b'p' | b'P' => {
            let text = unsafe { langinfo_to_str(if t.tm_hour < 12 { AM_STR } else { PM_STR }) };
            if spec == b'P' {
                text.to_ascii_lowercase()
            } else {
                String::from(text)
            }
        }
        b'r' => return format_string(b"%I:%M:%S %p", t),
        b'R' => return format_string(b"%H:%M", t),
        // Seconds since the Epoch. The local time zone applies for the years
        // mktime handles; the far years count as UTC.
        b's' => {
            if (-100_000..100_000).contains(&t.tm_year) {
                let mut copy = unsafe { core::ptr::read(t) };
                num(i64::from(unsafe { super::mktime(&mut copy) }), 1, b'0')
            } else {
                num(utc_seconds(t) - i64::from(t.tm_gmtoff), 1, b'0')
            }
        }
        b'S' => num(i64::from(t.tm_sec), 2, b'0'),
        b'T' | b'X' => return format_string(b"%H:%M:%S", t),
        b'u' => num(i64::from((t.tm_wday + 7 - 1) % 7 + 1), 1, b'0'),
        b'U' => num(i64::from((t.tm_yday + 7 - t.tm_wday) / 7), 2, b'0'),
        b'V' => num(iso_week(t).0, 2, b'0'),
        b'w' => num(i64::from(t.tm_wday), 1, b'0'),
        b'W' => num(i64::from((t.tm_yday + 7 - (t.tm_wday + 6) % 7) / 7), 2, b'0'),
        b'y' => num((i64::from(t.tm_year) % 100 + 100) % 100, 2, b'0'),
        b'z' => {
            let offset = i64::from(t.tm_gmtoff);
            let (sign, offset) = if offset < 0 { ('-', -offset) } else { ('+', offset) };
            let mins = offset / 60;
            format!("{}{:02}{:02}", sign, mins / 60, mins % 60)
        }
        b'Z' => {
            if t.tm_zone.is_null() {
                String::new()
            } else {
                String::from(
                    unsafe { CStr::from_ptr(t.tm_zone) }
                        .to_str()
                        .unwrap_or_default(),
                )
            }
        }
        _ => return None,
    })
}

fn format_string(format: &[u8], t: &tm) -> Option<String> {
    let mut out = Vec::new();
    if unsafe { format_into(&mut out, format, t) } {
        String::from_utf8(out).ok()
    } else {
        None
    }
}

/// Formats `format` into `out`; false when a conversion is unknown.
unsafe fn format_into(out: &mut Vec<u8>, format: &[u8], t: &tm) -> bool {
    let mut i = 0;
    while i < format.len() {
        if format[i] != b'%' {
            out.push(format[i]);
            i += 1;
            continue;
        }
        i += 1;
        let at = |k: usize| format.get(k).copied().unwrap_or(0);
        let mut pad = 0;
        if matches!(at(i), b'-' | b'_' | b'0') {
            pad = at(i);
            i += 1;
        }
        // `+` is a flag for %C, %F, %G and %Y; `%+` alone is the date format.
        let mut digits_end = i + usize::from(at(i) == b'+');
        let plus = at(i) == b'+';
        let mut width = 0usize;
        while at(digits_end).is_ascii_digit() {
            width = width.saturating_mul(10).saturating_add(usize::from(at(digits_end) - b'0'));
            digits_end += 1;
        }
        let wide = matches!(at(digits_end), b'C' | b'F' | b'G' | b'Y');
        let (plus, width) = if wide {
            let had_digits = digits_end > i + usize::from(plus);
            (plus, if width == 0 && had_digits { 1 } else { width })
        } else {
            (false, 0)
        };
        if wide {
            i = digits_end;
        }
        if matches!(at(i), b'E' | b'O') {
            i += 1;
        }
        let spec = at(i);
        i += 1;
        let text = if spec == b'+' {
            format_string(b"%a %b %d %T %Z %Y", t)
        } else {
            unsafe { conversion(spec, t, pad) }
        };
        let Some(text) = text else {
            return false;
        };
        let text = text.as_bytes();
        if width == 0 {
            out.extend_from_slice(text);
            continue;
        }
        // Width and plus: trim the sign and the leading zeros, then decide
        // the sign and the zeros from the digits that are left.
        let mut body = text;
        if matches!(body.first(), Some(b'+' | b'-')) {
            body = &body[1..];
        }
        while body.len() > 1 && body[0] == b'0' && body[1].is_ascii_digit() {
            body = &body[1..];
        }
        let k = body.len();
        let mut width = width.max(k);
        let digits = body.iter().take_while(|b| b.is_ascii_digit()).count();
        if t.tm_year < -1900 {
            out.push(b'-');
            width -= 1;
        } else if plus && digits + (width - k) >= if spec == b'C' { 3 } else { 5 } {
            out.push(b'+');
            width -= 1;
        }
        out.extend(core::iter::repeat_n(b'0', width.saturating_sub(k)));
        out.extend_from_slice(body);
    }
    true
}

/// The weekday of the last day of `year` (0 Sunday) counted the way ISO 8601
/// tells long years apart: a year of 53 weeks ends on a Thursday, or begins
/// on a Thursday of a leap year, which is the same as the year before it
/// ending on a Wednesday.
fn iso_p(year: i64) -> i64 {
    (year + year.div_euclid(4) - year.div_euclid(100) + year.div_euclid(400)).rem_euclid(7)
}

/// The number of weeks of the ISO 8601 year `year`: 52 or 53.
fn weeks_in_year(year: i64) -> i64 {
    if iso_p(year) == 4 || iso_p(year - 1) == 3 {
        53
    } else {
        52
    }
}

/// The ISO 8601 week (1 to 53) and the year it belongs to.
///
/// ## Source
/// https://en.wikipedia.org/wiki/ISO_week_date
fn iso_week(time: &tm) -> (i64, i64) {
    let year = i64::from(time.tm_year) + 1900;
    // Monday is 1 and Sunday is 7.
    let weekday = if time.tm_wday == 0 { 7 } else { i64::from(time.tm_wday) };
    let week = (i64::from(time.tm_yday) + 1 - weekday + 10) / 7;
    if week < 1 {
        (weeks_in_year(year - 1), year - 1)
    } else if week > weeks_in_year(year) {
        (1, year + 1)
    } else {
        (week, year)
    }
}
