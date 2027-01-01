//! `fnmatch.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/fnmatch.h.html>.

use alloc::vec::Vec;

use crate::platform::types::{c_char, c_int};

/// The input string does not match the specified pattern.
pub const FNM_NOMATCH: c_int = 1;

/// A slash in the string matches only a slash in the pattern.
pub const FNM_PATHNAME: c_int = 1;
/// Disable backslash escaping.
pub const FNM_NOESCAPE: c_int = 2;
/// Leading period in input string only matches period in pattern.
pub const FNM_PERIOD: c_int = 4;
/// Compare input string and pattern in a case-insensitive manner.
pub const FNM_CASEFOLD: c_int = 0x10;
/// Equivalent to `FNM_CASEFOLD`.
pub const FNM_IGNORECASE: c_int = FNM_CASEFOLD;
// TODO: FNM_EXTMATCH (Non-POSIX)

/// Pattern elements that are not characters.
const END: i32 = 0;
const UNMATCHABLE: i32 = -2;
const BRACKET: i32 = -3;
const QUESTION: i32 = -4;
const STAR: i32 = -5;

/// A string with the NUL that ends it read as a zero past its bytes.
#[derive(Clone, Copy)]
struct Text<'a>(&'a [u8]);

impl Text<'_> {
    fn at(self, i: usize) -> u8 {
        self.0.get(i).copied().unwrap_or(0)
    }
}

/// The character at the start of `bytes` and its length in bytes; `None`
/// for a sequence that is not UTF-8.
fn decode(bytes: &[u8]) -> Option<(i32, usize)> {
    let first = *bytes.first()?;
    let len = match first {
        0..=0x7f => return Some((i32::from(first), 1)),
        0xc2..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf4 => 4,
        _ => return None,
    };
    let chunk = bytes.get(..len)?;
    let c = core::str::from_utf8(chunk).ok()?.chars().next()?;
    Some((c as i32, len))
}

/// The next character of the string `s[i..i + n]`: its code (0 at the end,
/// -1 for a byte that is no character) and the step in bytes.
fn str_next(s: Text, i: usize, n: usize) -> (i32, usize) {
    if n == 0 {
        return (0, 0);
    }
    let end = i.saturating_add(n).min(s.0.len());
    let window = &s.0[i.min(end)..end];
    if window.is_empty() {
        return (0, 0);
    }
    if window[0] >= 128 {
        return match decode(window) {
            Some((c, len)) => (c, len),
            None => (-1, 1),
        };
    }
    (i32::from(window[0]), 1)
}

/// The next element of the pattern at `i` (`m` bytes may be read): the
/// character or one of the codes above, and the step in bytes.
fn pat_next(pat: Text, i: usize, m: usize, flags: c_int) -> (i32, usize) {
    let at = |k: usize| pat.at(i + k);
    if m == 0 || at(0) == 0 {
        return (END, 0);
    }
    let mut esc = 0;
    let mut start = 0;
    if at(0) == b'\\' && at(1) != 0 && flags & FNM_NOESCAPE == 0 {
        esc = 1;
        start = 1;
    } else {
        if at(0) == b'[' {
            let mut k = 1;
            if k < m && (at(k) == b'^' || at(k) == b'!') {
                k += 1;
            }
            if k < m && at(k) == b']' {
                k += 1;
            }
            while k < m && at(k) != 0 && at(k) != b']' {
                if k + 1 < m
                    && at(k + 1) != 0
                    && at(k) == b'['
                    && matches!(at(k + 1), b':' | b'.' | b'=')
                {
                    let z = at(k + 1);
                    k += 2;
                    if k < m && at(k) != 0 {
                        k += 1;
                    }
                    while k < m && at(k) != 0 && (at(k - 1) != z || at(k) != b']') {
                        k += 1;
                    }
                    if k == m || at(k) == 0 {
                        break;
                    }
                }
                k += 1;
            }
            if k == m || at(k) == 0 {
                return (i32::from(b'['), 1);
            }
            return (BRACKET, k + 1);
        }
        if at(0) == b'*' {
            return (STAR, 1);
        }
        if at(0) == b'?' {
            return (QUESTION, 1);
        }
    }
    if at(start) >= 128 {
        let window_end = pat.0.len().min(i + m.min(pat.0.len() - i.min(pat.0.len())));
        return match decode(&pat.0[(i + start).min(window_end)..window_end]) {
            Some((c, len)) => (c, len + esc),
            None => (UNMATCHABLE, 0),
        };
    }
    (i32::from(at(start)), 1 + esc)
}

/// The one name that a pattern with no special character stands for, its escapes taken off;
/// `None` for a pattern with a `*`, a `?` or a bracket expression.
pub(crate) fn literal_name(pattern: &[u8], flags: c_int) -> Option<Vec<u8>> {
    let mut name = Vec::new();
    let mut i = 0;
    while let Some(&byte) = pattern.get(i) {
        match byte {
            b'*' | b'?' => return None,
            // A `[` that no `]` closes is an ordinary character.
            b'[' if pat_next(Text(pattern), i, usize::MAX, flags).0 == BRACKET => return None,
            b'\\' if flags & FNM_NOESCAPE == 0 && i + 1 < pattern.len() => {
                i += 1;
                name.push(pattern[i]);
            }
            _ => name.push(byte),
        }
        i += 1;
    }
    Some(name)
}

fn casefold(k: i32) -> i32 {
    let Some(c) = u32::try_from(k).ok().and_then(char::from_u32) else {
        return k;
    };
    let upper = {
        let mut u = c.to_uppercase();
        match (u.next(), u.next()) {
            (Some(x), None) => x,
            _ => c,
        }
    };
    if upper != c {
        return upper as i32;
    }
    let mut l = c.to_lowercase();
    match (l.next(), l.next()) {
        (Some(x), None) => x as i32,
        _ => k,
    }
}

fn in_class(name: &[u8], c: i32) -> bool {
    let Some(c) = u32::try_from(c).ok().and_then(char::from_u32) else {
        return false;
    };
    match name {
        b"alpha" => c.is_alphabetic(),
        b"alnum" => c.is_alphanumeric(),
        b"digit" => c.is_ascii_digit(),
        b"xdigit" => c.is_ascii_hexdigit(),
        b"lower" => c.is_lowercase(),
        b"upper" => c.is_uppercase(),
        b"space" => c.is_whitespace(),
        b"blank" => c == ' ' || c == '\t',
        b"cntrl" => c.is_control(),
        b"punct" => c.is_ascii_punctuation() || (!c.is_ascii() && !c.is_alphanumeric() && !c.is_whitespace() && !c.is_control()),
        b"print" => !c.is_control(),
        b"graph" => !c.is_control() && !c.is_whitespace(),
        _ => false,
    }
}

/// Whether `k` (or its case-folded `kfold`) is in the bracket expression
/// that starts at `pat[i]`.
fn match_bracket(pat: Text, i: usize, k: i32, kfold: i32) -> bool {
    let at = |p: usize| pat.at(p);
    let mut p = i + 1;
    let mut inv = false;
    if at(p) == b'^' || at(p) == b'!' {
        inv = true;
        p += 1;
    }
    if at(p) == b']' {
        if k == i32::from(b']') {
            return !inv;
        }
        p += 1;
    } else if at(p) == b'-' {
        if k == i32::from(b'-') {
            return !inv;
        }
        p += 1;
    }
    let mut wc = i32::from(at(p - 1));
    while at(p) != b']' {
        if at(p) == b'-' && at(p + 1) != b']' {
            let Some((wc2, l)) = decode(&pat.0[(p + 1).min(pat.0.len())..]) else {
                return false;
            };
            if wc <= wc2 && (k.wrapping_sub(wc) as u32 <= (wc2 - wc) as u32
                || kfold.wrapping_sub(wc) as u32 <= (wc2 - wc) as u32)
            {
                return !inv;
            }
            p += l;
            continue;
        }
        if at(p) == b'[' && matches!(at(p + 1), b':' | b'.' | b'=') {
            let z = at(p + 1);
            let p0 = p + 2;
            p += 3;
            while at(p - 1) != z || at(p) != b']' {
                p += 1;
            }
            if z == b':' && p - 1 - p0 < 16 && (in_class(&pat.0[p0..p - 1], k) || in_class(&pat.0[p0..p - 1], kfold)) {
                return !inv;
            }
            p += 1;
            continue;
        }
        if at(p) < 128 {
            wc = i32::from(at(p));
            p += 1;
        } else {
            let Some((c, l)) = decode(&pat.0[p.min(pat.0.len())..]) else {
                return false;
            };
            wc = c;
            p += l;
        }
        if wc == k || wc == kfold {
            return !inv;
        }
    }
    inv
}

fn matches_one(pat: Text, p_start: usize, c: i32, k: i32, kfold: i32) -> bool {
    if c == BRACKET {
        match_bracket(pat, p_start, k, kfold)
    } else {
        c == QUESTION || k == c || kfold == c
    }
}

/// The matcher of musl: the head of the pattern is matched first, then the
/// tail after the last star, then the pieces between the stars in order.
fn fnmatch_internal(
    pat: Text,
    mut pi: usize,
    mut m: usize,
    s: Text,
    mut si: usize,
    mut n: usize,
    flags: c_int,
) -> c_int {
    let fold = flags & FNM_CASEFOLD != 0;
    // A period may stand escaped in the pattern.
    let escape = flags & FNM_NOESCAPE == 0 && pat.at(pi) == b'\\';
    if flags & FNM_PERIOD != 0 && s.at(si) == b'.' && pat.at(pi + usize::from(escape)) != b'.' {
        return FNM_NOMATCH;
    }
    loop {
        let (c, pinc) = pat_next(pat, pi, m, flags);
        match c {
            UNMATCHABLE => return FNM_NOMATCH,
            STAR => {
                pi += 1;
                m = m.saturating_sub(1);
                break;
            }
            _ => {
                let (k, sinc) = str_next(s, si, n);
                if k <= 0 {
                    return if c == END { 0 } else { FNM_NOMATCH };
                }
                si += sinc;
                n -= sinc;
                let kfold = if fold { casefold(k) } else { k };
                if !matches_one(pat, pi, c, k, kfold) {
                    return FNM_NOMATCH;
                }
                pi += pinc;
                m = m.saturating_sub(pinc);
            }
        }
    }

    // The real length of the rest of the pattern.
    let rest = pat.0.len().saturating_sub(pi);
    let nul = pat.0[pi.min(pat.0.len())..].iter().position(|&b| b == 0).unwrap_or(rest);
    m = m.min(nul).min(rest);
    let endpat = pi + m;

    // The last star and the characters wanted after it.
    let mut p = pi;
    let mut ptail = pi;
    let mut tailcnt = 0usize;
    while p < endpat {
        let (c, pinc) = pat_next(pat, p, endpat - p, flags);
        match c {
            UNMATCHABLE => return FNM_NOMATCH,
            STAR => {
                tailcnt = 0;
                ptail = p + 1;
            }
            _ => tailcnt += 1,
        }
        p += pinc;
    }

    // The real length of the rest of the string.
    let srest = s.0.len().saturating_sub(si);
    let snul = s.0[si.min(s.0.len())..].iter().position(|&b| b == 0).unwrap_or(srest);
    n = n.min(snul).min(srest);
    let mut endstr = si + n;
    if n < tailcnt {
        return FNM_NOMATCH;
    }

    // The final tailcnt characters of the string, by UTF-8.
    let mut sp = endstr;
    while sp > si && tailcnt > 0 {
        if s.at(sp - 1) < 128 {
            sp -= 1;
        } else {
            sp -= 1;
            while s.at(sp).wrapping_sub(0x80) < 0x40 && sp > si {
                sp -= 1;
            }
        }
        tailcnt -= 1;
    }
    if tailcnt > 0 {
        return FNM_NOMATCH;
    }
    let stail = sp;

    // The tails of the pattern and the string match.
    let mut p = ptail;
    loop {
        let (c, pinc) = pat_next(pat, p, endpat - p, flags);
        p += pinc;
        let (k, sinc) = str_next(s, sp, endstr - sp);
        if k <= 0 {
            if c != END {
                return FNM_NOMATCH;
            }
            break;
        }
        sp += sinc;
        let kfold = if fold { casefold(k) } else { k };
        if !matches_one(pat, p - pinc, c, k, kfold) {
            return FNM_NOMATCH;
        }
    }

    endstr = stail;
    let endpat = ptail;

    // The pieces between the stars, each at its first place.
    while pi < endpat {
        let mut p = pi;
        let mut sp = si;
        let mut c;
        loop {
            let (cc, pinc) = pat_next(pat, p, endpat - p, flags);
            c = cc;
            p += pinc;
            if c == STAR {
                pi = p;
                si = sp;
                break;
            }
            let (k, sinc) = str_next(s, sp, endstr - sp);
            if k == 0 {
                return FNM_NOMATCH;
            }
            let kfold = if fold { casefold(k) } else { k };
            if !matches_one(pat, p - pinc, c, k, kfold) {
                break;
            }
            sp += sinc;
        }
        if c == STAR {
            continue;
        }
        let (k, sinc) = str_next(s, si, endstr - si);
        if k > 0 {
            si += sinc;
        } else {
            si += 1;
            while str_next(s, si, endstr - si).0 < 0 {
                si += 1;
            }
        }
    }
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/fnmatch.html>.
///
/// Checks the `input` string to see if it matches `pattern`. The matcher is
/// that of musl; inside a bracket expression a backslash is an ordinary
/// character.
///
/// # Safety
///
/// The `input` and `pattern` parameters must be non-null and properly aligned.
#[unsafe(no_mangle)]
#[linkage = "weak"] // often redefined in GNU programs
pub unsafe extern "C" fn fnmatch(
    pattern: *const c_char,
    input: *const c_char,
    flags: c_int,
) -> c_int {
    let pat = unsafe { core::ffi::CStr::from_ptr(pattern) }.to_bytes();
    let s = unsafe { core::ffi::CStr::from_ptr(input) }.to_bytes();
    let (pat, s) = (Text(pat), Text(s));
    if flags & FNM_PATHNAME == 0 {
        return fnmatch_internal(pat, 0, usize::MAX, s, 0, usize::MAX, flags);
    }
    let (mut pi, mut si) = (0, 0);
    loop {
        let mut se = si;
        while s.at(se) != 0 && s.at(se) != b'/' {
            se += 1;
        }
        let mut pe = pi;
        let (mut c, mut inc);
        loop {
            (c, inc) = pat_next(pat, pe, usize::MAX, flags);
            if c == UNMATCHABLE {
                return FNM_NOMATCH;
            }
            if c == END || c == i32::from(b'/') {
                break;
            }
            pe += inc;
        }
        if c != i32::from(s.at(se)) {
            return FNM_NOMATCH;
        }
        if fnmatch_internal(pat, pi, pe - pi, s, si, se - si, flags) != 0 {
            return FNM_NOMATCH;
        }
        if c == 0 {
            return 0;
        }
        si = se + 1;
        pi = pe + inc;
    }
}
