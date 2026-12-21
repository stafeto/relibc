//! The scanf family: `fscanf`, `sscanf`, `fwscanf` and `swscanf` with their
//! `v` forms.
//!
//! The conversions follow the vfscanf of musl 1.2.5 (MIT licence, Copyright
//! 2005-2020 Rich Felker, et al.): the scan reads one character at a time
//! and pushes back the one it does not use, so that what the stream holds
//! after a call is exactly what the call did not consume. A conversion that
//! fails gives its count of characters back to zero, which is how the
//! caller tells a matching failure from a match.

use crate::{
    header::{errno::ERANGE, stdio::FILE, stdlib},
    platform::{
        self,
        types::{c_char, c_int, c_void, wchar_t},
    },
};
use alloc::{string::{String, ToString}, vec::Vec};
use core::ffi::VaList as va_list;

/// Characters of the input, one at a time, with one pushed back.
pub trait Source {
    /// The next character; `None` at the end of the input.
    fn get(&mut self) -> Option<u32>;
    /// Puts back the character `get` returned last.
    fn unget(&mut self, c: u32);
}

/// A narrow stream, read by bytes. The stream is locked by the caller.
pub struct ByteStream<'a>(pub &'a mut FILE);

impl Source for ByteStream<'_> {
    fn get(&mut self) -> Option<u32> {
        match unsafe { super::getc_raw(&raw mut *self.0) } {
            super::EOF => None,
            byte => Some(byte as u32),
        }
    }

    fn unget(&mut self, c: u32) {
        self.0.push_unget(c as u8);
    }
}

/// A wide stream, read by the characters of its UTF-8 text.
pub struct WideStream<'a>(pub &'a mut FILE);

impl Source for WideStream<'_> {
    fn get(&mut self) -> Option<u32> {
        match unsafe { crate::header::wchar::fgetwc_unlocked(&raw mut *self.0) } {
            crate::header::wctype::WEOF => None,
            wc => Some(wc as u32),
        }
    }

    fn unget(&mut self, c: u32) {
        let mut utf8 = [0u8; 4];
        let text = char::from_u32(c)
            .unwrap_or(char::REPLACEMENT_CHARACTER)
            .encode_utf8(&mut utf8);
        // The bytes come back last first, so that the first one is read first.
        for &byte in text.as_bytes().iter().rev() {
            self.0.push_unget(byte);
        }
    }
}

/// A string of bytes in memory, for `sscanf`.
pub struct Bytes<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Bytes<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Bytes { bytes, at: 0 }
    }
}

impl Source for Bytes<'_> {
    fn get(&mut self) -> Option<u32> {
        let c = *self.bytes.get(self.at)?;
        self.at += 1;
        Some(u32::from(c))
    }

    fn unget(&mut self, _: u32) {
        self.at -= 1;
    }
}

/// A string of wide characters in memory, for `swscanf`.
pub struct WideChars<'a> {
    chars: &'a [wchar_t],
    at: usize,
}

impl<'a> WideChars<'a> {
    pub fn new(chars: &'a [wchar_t]) -> Self {
        WideChars { chars, at: 0 }
    }
}

impl Source for WideChars<'_> {
    fn get(&mut self) -> Option<u32> {
        let c = *self.chars.get(self.at)?;
        self.at += 1;
        Some(c as u32)
    }

    fn unget(&mut self, _: u32) {
        self.at -= 1;
    }
}

/// The widths of the integers a conversion stores, and the floats.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Size {
    Char,
    Short,
    Default,
    Long,
    LongDouble,
    LongLong,
}

enum Fail {
    /// The input ended before the first conversion matched.
    Input,
    /// The input does not match.
    Match,
    /// The format is wrong.
    Format,
}

fn is_space(c: u32, wide: bool) -> bool {
    match c {
        0x20 | 0x09..=0x0d => true,
        0..=0x7f => false,
        _ => wide && char::from_u32(c).is_some_and(char::is_whitespace),
    }
}

fn digit_value(c: Option<u32>) -> u32 {
    match c {
        Some(c @ 0x30..=0x39) => c - 0x30,
        Some(c @ 0x41..=0x5a) => c - 0x41 + 10,
        Some(c @ 0x61..=0x7a) => c - 0x61 + 10,
        _ => 255,
    }
}

/// The digits of the mantissa of a floating-point number, up to a limit: a
/// longer number keeps its first digits, the count of the integer digits
/// left out (a power of the base) and whether a nonzero digit was left out.
struct Mantissa {
    text: String,
    nonzero: bool,
    int_dropped: i64,
    sticky: bool,
}

/// The most digits of a mantissa the text keeps (the digits that bear on
/// the rounding of a binary128 number are fewer than 11600).
const MANTISSA_DIGITS: usize = 20000;

impl Mantissa {
    fn new() -> Self {
        Mantissa {
            text: String::new(),
            nonzero: false,
            int_dropped: 0,
            sticky: false,
        }
    }

    fn digit(&mut self, d: u8, after_radix: bool) {
        if d != b'0' {
            self.nonzero = true;
        }
        // Zeros before the first digit that is not zero and before the
        // point change nothing.
        if !self.nonzero && !after_radix {
            return;
        }
        if self.text.len() < MANTISSA_DIGITS {
            self.text.push(char::from(d));
        } else {
            if !after_radix {
                self.int_dropped += 1;
            }
            if d != b'0' {
                self.sticky = true;
            }
        }
    }

    fn radix(&mut self) {
        if self.text.len() < MANTISSA_DIGITS {
            self.text.push('.');
        }
    }

    /// The text of the number: the digits, and the exponent `marker`
    /// (`e` or `p`) with `exponent` and the power of the dropped digits;
    /// `unit` is how many exponent steps one digit makes.
    fn finish(mut self, marker: char, exponent: i64, unit: i64) -> String {
        if !self.text.bytes().any(|b| b.is_ascii_hexdigit()) {
            self.text.push('0');
        }
        if self.sticky {
            self.text.push('1');
            if !self.text.contains('.') {
                self.int_dropped -= 1;
            }
        }
        let total = exponent.saturating_add(self.int_dropped.saturating_mul(unit));
        if total != 0 {
            self.text.push(marker);
            self.text.push_str(&total.to_string());
        }
        self.text
    }
}

/// The scan of one directive: the characters it has taken, up to the width.
struct Scan<'a, S: Source> {
    src: &'a mut S,
    wide: bool,
    /// Characters taken since `limit`.
    count: usize,
    /// The field width, 0 for none.
    width: usize,
    /// The character `get` returned last, if there is one to put back.
    last: Option<u32>,
}

impl<S: Source> Scan<'_, S> {
    /// Starts a count with the width `width` (0 for none).
    fn limit(&mut self, width: usize) {
        self.count = 0;
        self.width = width;
    }

    fn getc(&mut self) -> Option<u32> {
        if self.width != 0 && self.count >= self.width {
            self.last = None;
            return None;
        }
        let c = self.src.get();
        self.last = c;
        if c.is_some() {
            self.count += 1;
        }
        c
    }

    fn ungetc(&mut self) {
        if let Some(c) = self.last.take() {
            self.src.unget(c);
            self.count -= 1;
        }
    }

    fn space(&self, c: Option<u32>) -> bool {
        c.is_some_and(|c| is_space(c, self.wide))
    }

    /// The digits of an integer by `base` (0 for the prefix to say) as
    /// `intscan` of musl reads them, up to the largest unsigned value.
    fn integer(&mut self, mut base: u32) -> u64 {
        let mut c;
        loop {
            c = self.getc();
            if !self.space(c) {
                break;
            }
        }
        let mut negative = false;
        if c == Some(u32::from(b'+')) || c == Some(u32::from(b'-')) {
            negative = c == Some(u32::from(b'-'));
            c = self.getc();
        }
        if (base == 0 || base == 16) && c == Some(u32::from(b'0')) {
            c = self.getc();
            if c.is_some_and(|c| c | 32 == u32::from(b'x')) {
                c = self.getc();
                if digit_value(c) >= 16 {
                    self.ungetc();
                    self.limit(0);
                    return 0;
                }
                base = 16;
            } else if base == 0 {
                base = 8;
            }
        } else {
            if base == 0 {
                base = 10;
            }
            if digit_value(c) >= base {
                self.ungetc();
                self.limit(0);
                return 0;
            }
        }
        let mut value: u64 = 0;
        let mut overflow = false;
        while digit_value(c) < base {
            let digit = u64::from(digit_value(c));
            match value
                .checked_mul(u64::from(base))
                .and_then(|v| v.checked_add(digit))
            {
                Some(v) if !overflow => value = v,
                _ => overflow = true,
            }
            c = self.getc();
        }
        self.ungetc();
        if overflow {
            platform::ERRNO.set(ERANGE);
            return u64::MAX;
        }
        if negative { value.wrapping_neg() } else { value }
    }

    /// The exponent of a floating-point number after its `e` or `p`, with
    /// its sign; `None` when there are no digits. A value too large for
    /// `i64` stays at the largest one.
    fn exponent(&mut self) -> Option<i64> {
        let mut c = self.getc();
        let mut negative = false;
        if c == Some(u32::from(b'+')) || c == Some(u32::from(b'-')) {
            negative = c == Some(u32::from(b'-'));
            c = self.getc();
        }
        if !c.is_some_and(|c| (0x30..=0x39).contains(&c)) {
            self.ungetc();
            return None;
        }
        let mut value: i64 = 0;
        while let Some(d @ 0x30..=0x39) = c {
            value = value.saturating_mul(10).saturating_add(i64::from(d - 0x30));
            c = self.getc();
        }
        self.ungetc();
        Some(if negative { -value } else { value })
    }

    /// The text of a floating-point number as `floatscan` of musl takes it
    /// (infinity, NaN, hexadecimal and decimal forms); `None` when none
    /// matches. The text converts by `strtod` and its kin.
    fn float(&mut self) -> Option<String> {
        let mut c;
        loop {
            c = self.getc();
            if !self.space(c) {
                break;
            }
        }
        let mut text = String::new();
        if c == Some(u32::from(b'+')) || c == Some(u32::from(b'-')) {
            text.push(char::from(c.unwrap() as u8));
            c = self.getc();
        }
        let lower = |c: Option<u32>| c.map(|c| c | 32);
        let mut i = 0;
        while i < 8 && lower(c) == Some(u32::from(b"infinity"[i])) {
            if i < 7 {
                c = self.getc();
            }
            i += 1;
        }
        if i == 3 || i == 8 {
            if i != 8 {
                self.ungetc();
            }
            text.push_str("inf");
            return Some(text);
        }
        if i == 0 {
            while i < 3 && lower(c) == Some(u32::from(b"nan"[i])) {
                if i < 2 {
                    c = self.getc();
                }
                i += 1;
            }
        }
        if i == 3 {
            if self.getc() != Some(u32::from(b'(')) {
                self.ungetc();
                text.push_str("nan");
                return Some(text);
            }
            loop {
                let d = self.getc();
                if d.is_some_and(|d| {
                    char::from_u32(d).is_some_and(|d| d.is_ascii_alphanumeric() || d == '_')
                }) {
                    continue;
                }
                if d == Some(u32::from(b')')) {
                    text.push_str("nan");
                    return Some(text);
                }
                self.ungetc();
                self.limit(0);
                return None;
            }
        }
        if i != 0 {
            self.ungetc();
            self.limit(0);
            return None;
        }

        let digit = |c: Option<u32>| c.is_some_and(|c| (0x30..=0x39).contains(&c));
        let mut mantissa = Mantissa::new();
        let mut got_digit = false;
        let mut got_radix = false;
        let hex = if c == Some(u32::from(b'0')) {
            c = self.getc();
            if lower(c) == Some(u32::from(b'x')) {
                c = self.getc();
                true
            } else {
                self.ungetc();
                c = Some(u32::from(b'0'));
                false
            }
        } else {
            false
        };

        // The digits and the point; the hexadecimal digits include a to f.
        loop {
            if c == Some(u32::from(b'.')) {
                if got_radix {
                    break;
                }
                got_radix = true;
                mantissa.radix();
            } else if digit(c) || (hex && digit_value(c) < 16) {
                got_digit = true;
                mantissa.digit(c.unwrap() as u8, got_radix);
            } else {
                break;
            }
            c = self.getc();
        }

        let marker = if hex { b'p' } else { b'e' };
        let mut exponent = 0;
        if !got_digit {
            self.ungetc();
            self.limit(0);
            return None;
        }
        if lower(c) == Some(u32::from(marker)) {
            match self.exponent() {
                Some(e) => exponent = e,
                None => {
                    self.limit(0);
                    return None;
                }
            }
        } else if c.is_some() {
            self.ungetc();
        }
        let body = mantissa.finish(char::from(marker), exponent, if hex { 4 } else { 1 });
        text.push_str(if hex { "0x" } else { "" });
        text.push_str(&body);
        Some(text)
    }
}

unsafe extern "C" {
    fn relibc_strtod(s: *const c_char, endptr: *mut *mut c_char) -> f64;
    fn relibc_strtof(s: *const c_char, endptr: *mut *mut c_char) -> f32;
    /// Stores the long double read from `s` in the 16 bytes at `out`.
    fn relibc_strtold_out(s: *const c_char, out: *mut c_void);
}

/// A set of characters for `%[`: ranges, and whether the set is inverted.
struct ScanSet {
    ranges: Vec<(u32, u32)>,
    invert: bool,
}

impl ScanSet {
    fn contains(&self, c: u32) -> bool {
        self.ranges.iter().any(|&(lo, hi)| (lo..=hi).contains(&c)) != self.invert
    }
}

/// Reads the set of `%[` that starts after the bracket at `fmt[*p]`; `*p`
/// ends on the closing bracket.
fn scan_set(fmt: &[u32], p: &mut usize) -> Option<ScanSet> {
    let at = |i: usize| fmt.get(i).copied().unwrap_or(0);
    *p += 1;
    let invert = at(*p) == u32::from(b'^');
    if invert {
        *p += 1;
    }
    let mut ranges = Vec::new();
    if at(*p) == u32::from(b'-') || at(*p) == u32::from(b']') {
        ranges.push((at(*p), at(*p)));
        *p += 1;
    }
    while at(*p) != u32::from(b']') {
        if at(*p) == 0 {
            return None;
        }
        if at(*p) == u32::from(b'-') && at(*p + 1) != 0 && at(*p + 1) != u32::from(b']') {
            let lo = at(*p - 1);
            *p += 1;
            ranges.push((lo, at(*p)));
        }
        ranges.push((at(*p), at(*p)));
        *p += 1;
    }
    Some(ScanSet { ranges, invert })
}

fn store_int(dest: *mut c_void, size: Size, value: u64) {
    if dest.is_null() {
        return;
    }
    unsafe {
        match size {
            Size::Char => *dest.cast::<u8>() = value as u8,
            Size::Short => *dest.cast::<u16>() = value as u16,
            Size::Default => *dest.cast::<u32>() = value as u32,
            Size::Long | Size::LongDouble | Size::LongLong => *dest.cast::<u64>() = value,
        }
    }
}

/// A growing buffer for the `m` modifier, or a fixed place.
struct Out {
    base: *mut u8,
    at: usize,
    cap: usize,
    alloc: bool,
    unit: usize,
}

impl Out {
    fn put(&mut self, bytes: &[u8]) -> bool {
        if self.alloc && self.at + bytes.len() > self.cap {
            let cap = (self.cap * 2 + 1).max(self.at + bytes.len());
            let new = unsafe { stdlib::realloc(self.base.cast(), cap * self.unit) }.cast::<u8>();
            if new.is_null() {
                return false;
            }
            self.base = new;
            self.cap = cap;
        }
        if !self.base.is_null() {
            unsafe {
                self.base
                    .add(self.at * self.unit)
                    .copy_from_nonoverlapping(bytes.as_ptr(), bytes.len());
            }
        }
        self.at += bytes.len() / self.unit;
        true
    }
}

/// Decodes UTF-8 bytes one at a time.
#[derive(Default)]
struct Utf8 {
    bytes: [u8; 4],
    len: usize,
}

impl Utf8 {
    /// `Ok(Some(c))` with a character done, `Ok(None)` with more bytes
    /// wanted, `Err` for text that is not UTF-8.
    fn push(&mut self, byte: u8) -> Result<Option<u32>, ()> {
        self.bytes[self.len] = byte;
        self.len += 1;
        match core::str::from_utf8(&self.bytes[..self.len]) {
            Ok(text) => {
                self.len = 0;
                Ok(text.chars().next().map(|c| c as u32))
            }
            Err(e) if e.error_len().is_none() && self.len < 4 => Ok(None),
            Err(_) => Err(()),
        }
    }
}

pub unsafe fn scan<S: Source>(src: &mut S, fmt: &[u32], wide: bool, mut ap: va_list) -> c_int {
    let mut s = Scan {
        src,
        wide,
        count: 0,
        width: 0,
        last: None,
    };
    let at = |i: usize| fmt.get(i).copied().unwrap_or(0);
    let mut matches: c_int = 0;
    let mut pos: usize = 0;
    let mut p = 0;
    let result = (|| -> Result<(), Fail> {
        while at(p) != 0 {
            let f = at(p);
            if is_space(f, wide) {
                while is_space(at(p + 1), wide) {
                    p += 1;
                }
                s.limit(0);
                loop {
                    let c = s.getc();
                    if !s.space(c) {
                        break;
                    }
                }
                s.ungetc();
                pos += s.count;
                p += 1;
                continue;
            }
            if f != u32::from(b'%') || at(p + 1) == u32::from(b'%') {
                s.limit(0);
                let c = if f == u32::from(b'%') {
                    p += 1;
                    loop {
                        let c = s.getc();
                        if !s.space(c) {
                            break c;
                        }
                    }
                } else {
                    s.getc()
                };
                if c != Some(at(p)) {
                    s.ungetc();
                    return Err(if c.is_none() { Fail::Input } else { Fail::Match });
                }
                pos += s.count;
                p += 1;
                continue;
            }

            p += 1;
            let dest: *mut c_void = if at(p) == u32::from(b'*') {
                p += 1;
                core::ptr::null_mut()
            } else {
                unsafe { ap.next_arg::<*mut c_void>() }
            };

            let mut width = 0usize;
            while (0x30..=0x39).contains(&at(p)) {
                width = width.saturating_mul(10).saturating_add((at(p) - 0x30) as usize);
                p += 1;
            }

            let alloc = at(p) == u32::from(b'm');
            if alloc {
                p += 1;
            }
            let alloc = alloc && !dest.is_null();

            let mut size = Size::Default;
            match char::from_u32(at(p)).unwrap_or('\0') {
                'h' => {
                    p += 1;
                    if at(p) == u32::from(b'h') {
                        p += 1;
                        size = Size::Char;
                    } else {
                        size = Size::Short;
                    }
                }
                'l' => {
                    p += 1;
                    if at(p) == u32::from(b'l') {
                        p += 1;
                        size = Size::LongLong;
                    } else {
                        size = Size::Long;
                    }
                }
                'j' => {
                    p += 1;
                    size = Size::LongLong;
                }
                'z' | 't' => {
                    p += 1;
                    size = Size::Long;
                }
                'L' => {
                    p += 1;
                    size = Size::LongDouble;
                }
                _ => {}
            }

            let mut t = char::from_u32(at(p)).unwrap_or('\0');
            if t == 'C' || t == 'S' {
                t = t.to_ascii_lowercase();
                size = Size::Long;
            }
            if !matches!(
                t,
                'd' | 'i' | 'o' | 'u' | 'x' | 'X' | 'a' | 'e' | 'f' | 'g' | 'A' | 'E' | 'F' | 'G'
                    | 's' | 'c' | '[' | 'p' | 'n'
            ) {
                return Err(Fail::Format);
            }

            match t {
                'c' => width = width.max(1),
                '[' => {}
                'n' => {
                    store_int(dest, size, pos as u64);
                    p += 1;
                    continue;
                }
                _ => {
                    s.limit(0);
                    loop {
                        let c = s.getc();
                        if !s.space(c) {
                            break;
                        }
                    }
                    s.ungetc();
                    pos += s.count;
                }
            }

            s.limit(width);
            if s.getc().is_none() {
                return Err(Fail::Input);
            }
            s.ungetc();

            match t {
                's' | 'c' | '[' => {
                    let set = if t == '[' {
                        match scan_set(fmt, &mut p) {
                            Some(set) => set,
                            None => return Err(Fail::Format),
                        }
                    } else {
                        ScanSet {
                            ranges: if t == 's' {
                                // The inverse of the white space.
                                Vec::from([(0x09, 0x0d), (0x20, 0x20)])
                            } else {
                                Vec::new()
                            },
                            invert: true,
                        }
                    };
                    // The unit is a wide character for `l`, a byte otherwise.
                    let wide_out = size == Size::Long;
                    let unit = if wide_out { core::mem::size_of::<wchar_t>() } else { 1 };
                    let mut out = Out {
                        base: if alloc { core::ptr::null_mut() } else { dest.cast() },
                        at: 0,
                        cap: 0,
                        alloc,
                        unit,
                    };
                    let mut decoder = Utf8::default();
                    loop {
                        let c = s.getc();
                        let Some(c) = c else { break };
                        // `%s` stops at white space of the stream's kind; the
                        // set for it is the ASCII white space plus the wide ones.
                        let inside = if t == 's' {
                            !is_space(c, wide)
                        } else {
                            set.contains(c)
                        };
                        if !inside {
                            break;
                        }
                        let stored = if wide {
                            if wide_out {
                                out.put(&(c as wchar_t).to_ne_bytes())
                            } else {
                                match char::from_u32(c) {
                                    Some(ch) => {
                                        let mut buf = [0u8; 4];
                                        out.put(ch.encode_utf8(&mut buf).as_bytes())
                                    }
                                    None => return Err(Fail::Input),
                                }
                            }
                        } else if wide_out {
                            match decoder.push(c as u8) {
                                Ok(Some(wc)) => out.put(&(wc as wchar_t).to_ne_bytes()),
                                Ok(None) => true,
                                Err(()) => return Err(Fail::Input),
                            }
                        } else {
                            out.put(&[c as u8])
                        };
                        if !stored {
                            return Err(Fail::Format);
                        }
                    }
                    s.ungetc();
                    if wide_out && !wide && decoder.len != 0 {
                        return Err(Fail::Input);
                    }
                    if s.count == 0 {
                        return Err(Fail::Match);
                    }
                    if t == 'c' && s.count != width {
                        return Err(Fail::Match);
                    }
                    if t != 'c' {
                        let zero = [0u8; 4];
                        out.put(&zero[..unit]);
                        // The terminator is not a character of the result.
                        out.at -= 1;
                    }
                    if alloc {
                        unsafe { *dest.cast::<*mut c_void>() = out.base.cast() };
                    }
                }
                'p' | 'X' | 'x' | 'o' | 'd' | 'u' | 'i' => {
                    let base = match t {
                        'p' | 'X' | 'x' => 16,
                        'o' => 8,
                        'd' | 'u' => 10,
                        _ => 0,
                    };
                    let value = s.integer(base);
                    if s.count == 0 {
                        return Err(Fail::Match);
                    }
                    if t == 'p' && !dest.is_null() {
                        unsafe { *dest.cast::<usize>() = value as usize };
                    } else {
                        store_int(dest, size, value);
                    }
                }
                _ => {
                    let text = s.float();
                    if s.count == 0 {
                        return Err(Fail::Match);
                    }
                    if !dest.is_null() {
                        let mut bytes = text.unwrap_or_default().into_bytes();
                        bytes.push(0);
                        let cs = bytes.as_ptr().cast::<c_char>();
                        unsafe {
                            match size {
                                Size::Long | Size::LongLong => {
                                    *dest.cast::<f64>() = relibc_strtod(cs, core::ptr::null_mut());
                                }
                                Size::LongDouble => relibc_strtold_out(cs, dest),
                                _ => *dest.cast::<f32>() = relibc_strtof(cs, core::ptr::null_mut()),
                            }
                        }
                    }
                }
            }

            pos += s.count;
            if !dest.is_null() {
                matches += 1;
            }
            p += 1;
        }
        Ok(())
    })();
    match result {
        Ok(()) | Err(Fail::Match) => matches,
        Err(Fail::Input | Fail::Format) => {
            if matches == 0 {
                -1
            } else {
                matches
            }
        }
    }
}
