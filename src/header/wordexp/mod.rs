//! `wordexp.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/wordexp.h.html>.
//!
//! The words are expanded by `/bin/sh`: it is given a loop over them that
//! prints each result followed by a mark that no word contains.

use alloc::vec::Vec;
use core::ptr;

use crate::{
    header::{
        stdio::{fread, pclose, popen},
        stdlib::{free, malloc, realloc},
    },
    platform::types::{c_char, c_int, c_void, size_t},
};

pub const WRDE_DOOFFS: c_int = 1 << 0;
pub const WRDE_APPEND: c_int = 1 << 1;
pub const WRDE_NOCMD: c_int = 1 << 2;
pub const WRDE_REUSE: c_int = 1 << 3;
pub const WRDE_SHOWERR: c_int = 1 << 4;
pub const WRDE_UNDEF: c_int = 1 << 5;

pub const WRDE_NOSPACE: c_int = 1;
pub const WRDE_BADCHAR: c_int = 2;
pub const WRDE_BADVAL: c_int = 3;
pub const WRDE_CMDSUB: c_int = 4;
pub const WRDE_SYNTAX: c_int = 5;

#[repr(C)]
pub struct wordexp_t {
    pub we_wordc: size_t,
    pub we_wordv: *mut *mut c_char,
    pub we_offs: size_t,
}

/// The byte that ends a word in the output of the shell.
const MARK: u8 = 0x01;

/// The scan of the text for what `WRDE_BADCHAR`, `WRDE_CMDSUB` and
/// `WRDE_SYNTAX` name. It reads the text as the shell does: quotes, the
/// backslash, comments, `$'..'`, `${..}`, `$((..))`, `$(..)` and backquotes.
/// Every function gives the index after what it read, or the code of the
/// error.
struct Scan<'a> {
    text: &'a [u8],
    no_command: bool,
}

type Step = Result<usize, c_int>;

impl Scan<'_> {
    fn at(&self, i: usize) -> u8 {
        self.text.get(i).copied().unwrap_or(0)
    }

    fn find(&self, from: usize, byte: u8) -> Option<usize> {
        (from..self.text.len()).find(|&j| self.text[j] == byte)
    }

    /// The characters of the words: nothing the shell takes as an operator
    /// may stand outside quotes. The result is the text for the shell, in
    /// which a `$'..'` string is a string in single quotes (the shell may
    /// not know the form) and a comment is gone.
    fn top(&self) -> Result<Vec<u8>, c_int> {
        let mut out = Vec::with_capacity(self.text.len());
        let mut i = 0;
        let mut start = true;
        while i < self.text.len() {
            let c = self.text[i];
            match c {
                b' ' | b'\t' => {
                    start = true;
                    out.push(c);
                    i += 1;
                    continue;
                }
                b'\n' => return Err(WRDE_BADCHAR),
                b'#' if start => {
                    while i < self.text.len() && self.text[i] != b'\n' {
                        i += 1;
                    }
                    continue;
                }
                // A continuation line does not end the word.
                b'\\' if self.at(i + 1) == b'\n' => {
                    out.extend_from_slice(b"\\\n");
                    i += 2;
                    continue;
                }
                _ => {}
            }
            start = false;
            match c {
                b'|' | b'&' | b';' | b'<' | b'>' => return Err(WRDE_BADCHAR),
                b'(' | b')' => {
                    return Err(if self.no_command { WRDE_BADCHAR } else { WRDE_SYNTAX });
                }
                b'{' | b'}' if self.no_command => return Err(WRDE_BADCHAR),
                _ => {}
            }
            let next = self.unit(i, false)?;
            if c == b'$' && self.at(i + 1) == b'\'' {
                quote_dollar(&self.text[i + 2..next - 1], &mut out);
            } else {
                out.extend_from_slice(&self.text[i..next.min(self.text.len())]);
            }
            i = next;
        }
        Ok(out)
    }

    /// One quoted or expanded unit, or one character, at `i`.
    fn unit(&self, i: usize, dquote: bool) -> Step {
        match self.text[i] {
            b'\\' => Ok(i + 2),
            b'\'' if !dquote => match self.find(i + 1, b'\'') {
                Some(j) => Ok(j + 1),
                None => Err(WRDE_SYNTAX),
            },
            b'"' if !dquote => self.dquote(i + 1),
            b'`' => self.backquote(i + 1),
            b'$' => self.dollar(i, dquote),
            _ => Ok(i + 1),
        }
    }

    /// The inside of double quotes, from `i` to the closing quote.
    fn dquote(&self, mut i: usize) -> Step {
        while i < self.text.len() {
            if self.text[i] == b'"' {
                return Ok(i + 1);
            }
            i = self.unit(i, true)?;
        }
        Err(WRDE_SYNTAX)
    }

    fn backquote(&self, mut i: usize) -> Step {
        if self.no_command {
            return Err(WRDE_CMDSUB);
        }
        while i < self.text.len() {
            match self.text[i] {
                b'\\' => i += 2,
                b'`' => return Ok(i + 1),
                _ => i += 1,
            }
        }
        Err(WRDE_SYNTAX)
    }

    fn dollar(&self, i: usize, dquote: bool) -> Step {
        match self.at(i + 1) {
            b'(' if self.at(i + 2) == b'(' => self.arith(i + 3, dquote),
            b'(' => self.cmdsub(i + 2),
            b'{' => self.param(i + 2, dquote),
            b'\'' if !dquote => {
                let mut j = i + 2;
                while j < self.text.len() {
                    match self.text[j] {
                        b'\\' => j += 2,
                        b'\'' => return Ok(j + 1),
                        _ => j += 1,
                    }
                }
                Err(WRDE_SYNTAX)
            }
            _ => Ok(i + 1),
        }
    }

    /// `$(`..`)`: the end is the parenthesis that closes it, with the
    /// patterns of `case` left out.
    fn cmdsub(&self, mut i: usize) -> Step {
        if self.no_command {
            return Err(WRDE_CMDSUB);
        }
        let mut depth = 1;
        let mut cases = 0;
        let mut pattern = false;
        let mut expect_in = false;
        let mut word: &[u8] = &[];
        let mut word_start = 0;
        while i < self.text.len() {
            let c = self.text[i];
            if c.is_ascii_alphanumeric() || c == b'_' {
                if word.is_empty() {
                    word_start = i;
                }
                i += 1;
                word = &self.text[word_start..i];
                continue;
            }
            match word {
                b"case" => {
                    cases += 1;
                    expect_in = true;
                }
                b"in" if expect_in => {
                    expect_in = false;
                    pattern = true;
                }
                b"esac" if cases > 0 => {
                    cases -= 1;
                    pattern = false;
                }
                _ => {}
            }
            word = &[];
            match c {
                b'\\' => {
                    i += 2;
                    continue;
                }
                b'\'' => match self.find(i + 1, b'\'') {
                    Some(j) => {
                        i = j + 1;
                        continue;
                    }
                    None => return Err(WRDE_SYNTAX),
                },
                b'"' => {
                    i += 1;
                    loop {
                        match self.text.get(i) {
                            None => return Err(WRDE_SYNTAX),
                            Some(b'\\') => i += 2,
                            Some(b'"') => break,
                            Some(_) => i += 1,
                        }
                    }
                    i += 1;
                    continue;
                }
                b';' if cases > 0 && matches!(self.at(i + 1), b';' | b'&') => {
                    pattern = true;
                    i += 2;
                    continue;
                }
                b'(' if pattern => {}
                b'(' => depth += 1,
                b')' if pattern => pattern = false,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(i + 1);
                    }
                }
                _ => {}
            }
            i += 1;
        }
        Err(WRDE_SYNTAX)
    }

    /// `$((`..`))`: the body ends with two closing parentheses at the depth
    /// of its start. Another end makes it a command substitution.
    fn arith(&self, mut i: usize, dquote: bool) -> Step {
        let mut depth = 0;
        let start = i;
        while i < self.text.len() {
            match self.text[i] {
                b'(' => depth += 1,
                b')' => {
                    if depth == 0 {
                        if self.at(i + 1) == b')' {
                            return Ok(i + 2);
                        }
                        return Err(if self.no_command { WRDE_CMDSUB } else { WRDE_SYNTAX });
                    }
                    depth -= 1;
                }
                b'$' => {
                    i = self.dollar(i, dquote)?;
                    continue;
                }
                b'`' => {
                    i = self.backquote(i + 1)?;
                    continue;
                }
                b'\\' => {
                    i += 2;
                    continue;
                }
                b'\'' | b'"' => return Err(WRDE_SYNTAX),
                b'#' if i == start || matches!(self.text[i - 1], b' ' | b'\t' | b'\n') => {
                    return Err(WRDE_SYNTAX);
                }
                _ => {}
            }
            i += 1;
        }
        Err(WRDE_SYNTAX)
    }

    /// `${`..`}`: quotes and expansions in the word are read as they stand
    /// in a word of the shell; a nested expansion has quotes of its own.
    fn param(&self, mut i: usize, dquote: bool) -> Step {
        while i < self.text.len() {
            match self.text[i] {
                b'}' => return Ok(i + 1),
                b'\\' => i += 2,
                b'\'' if dquote => i += 1,
                b'\'' => match self.find(i + 1, b'\'') {
                    Some(j) => i = j + 1,
                    None => return Err(WRDE_SYNTAX),
                },
                b'"' => i = self.dquote(i + 1)?,
                b'`' => i = self.backquote(i + 1)?,
                b'$' => {
                    if self.at(i + 1) == b'\'' && self.no_command {
                        return Err(WRDE_SYNTAX);
                    }
                    i = if self.at(i + 1) == b'{' {
                        self.param(i + 2, false)?
                    } else {
                        self.dollar(i, dquote)?
                    };
                }
                _ => i += 1,
            }
        }
        Err(WRDE_SYNTAX)
    }
}

/// Looks at the text for the characters that are not allowed outside quotes
/// and for command substitution, which `WRDE_NOCMD` forbids.
fn check(text: &[u8], no_command: bool) -> Result<Vec<u8>, c_int> {
    Scan { text, no_command }.top()
}

/// The text of `$'..'` as a string in single quotes: the escapes of the
/// C language are replaced by the characters they stand for.
fn quote_dollar(inside: &[u8], out: &mut Vec<u8>) {
    let mut chars: Vec<u8> = Vec::new();
    let mut i = 0;
    while i < inside.len() {
        let c = inside[i];
        i += 1;
        if c != b'\\' || i >= inside.len() {
            chars.push(c);
            continue;
        }
        let e = inside[i];
        i += 1;
        match e {
            b'a' => chars.push(7),
            b'b' => chars.push(8),
            b'e' | b'E' => chars.push(27),
            b'f' => chars.push(12),
            b'n' => chars.push(b'\n'),
            b'r' => chars.push(b'\r'),
            b't' => chars.push(b'\t'),
            b'v' => chars.push(11),
            b'\\' | b'\'' | b'"' | b'?' => chars.push(e),
            b'0'..=b'7' => {
                let mut value = u32::from(e - b'0');
                let mut n = 1;
                while n < 3 && i < inside.len() && (b'0'..=b'7').contains(&inside[i]) {
                    value = value * 8 + u32::from(inside[i] - b'0');
                    i += 1;
                    n += 1;
                }
                chars.push(value as u8);
            }
            b'x' => {
                let mut value = 0u32;
                let mut n = 0;
                while n < 2 && i < inside.len() && inside[i].is_ascii_hexdigit() {
                    value = value * 16 + char::from(inside[i]).to_digit(16).unwrap_or(0);
                    i += 1;
                    n += 1;
                }
                chars.push(value as u8);
            }
            b'c' if i < inside.len() => {
                chars.push(inside[i] & 0x1f);
                i += 1;
            }
            _ => {
                chars.push(b'\\');
                chars.push(e);
            }
        }
    }
    out.push(b'\'');
    for &c in &chars {
        if c == b'\'' {
            out.extend_from_slice(b"'\\''");
        } else {
            out.push(c);
        }
    }
    out.push(b'\'');
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/wordexp.html>.
///
/// # Safety
/// `words` ends with a null; `pwordexp` is writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wordexp(
    words: *const c_char,
    pwordexp: *mut wordexp_t,
    flags: c_int,
) -> c_int {
    let text = unsafe { crate::c_str::CStr::from_ptr(words) }.to_bytes();
    let text = match check(text, flags & WRDE_NOCMD != 0) {
        Ok(text) => text,
        Err(code) => return code,
    };
    let we = unsafe { &mut *pwordexp };
    let mut script: Vec<u8> = Vec::new();
    script.extend_from_slice(b"{ ");
    if flags & WRDE_UNDEF != 0 {
        script.extend_from_slice(b"set -u; ");
    }
    script.extend_from_slice(b"for w in ");
    script.extend_from_slice(&text);
    // A newline ends the list of words, which a comment in it may have
    // taken to the end of its line.
    script.extend_from_slice(b"\ndo printf '%s\\n' \"$w\"");
    script.push(MARK);
    script.extend_from_slice(b"; done; }");
    if flags & WRDE_SHOWERR == 0 {
        script.extend_from_slice(b" 2>/dev/null");
    }
    script.push(0);
    let stream = unsafe { popen(script.as_ptr().cast(), c"r".as_ptr()) };
    if stream.is_null() {
        return WRDE_NOSPACE;
    }
    let mut output: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 512];
    loop {
        let n = unsafe { fread(chunk.as_mut_ptr().cast::<c_void>(), 1, chunk.len(), stream) };
        if n == 0 {
            break;
        }
        output.extend_from_slice(&chunk[..n]);
    }
    let status = unsafe { pclose(stream) };
    if status != 0 {
        return if flags & WRDE_UNDEF != 0 {
            WRDE_BADVAL
        } else {
            WRDE_SYNTAX
        };
    }

    // Each word is followed by the mark and a newline.
    let mut found: Vec<&[u8]> = Vec::new();
    let mut rest = output.as_slice();
    while let Some(at) = rest.iter().position(|&b| b == MARK) {
        found.push(&rest[..at]);
        rest = &rest[(at + 2).min(rest.len())..];
    }

    // With WRDE_APPEND the words go after those the vector holds; otherwise
    // the vector starts again, after `we_offs` empty places if asked.
    let append = flags & WRDE_APPEND != 0 && !we.we_wordv.is_null();
    let (old_count, offs) = if append {
        (we.we_wordc, we.we_offs)
    } else if flags & WRDE_DOOFFS != 0 {
        (0, we.we_offs)
    } else {
        (0, 0)
    };
    let base = offs;
    let total = base + old_count + found.len() + 1;
    let vector = if append {
        unsafe {
            realloc(
                we.we_wordv.cast(),
                total * core::mem::size_of::<*mut c_char>(),
            )
        }
    } else {
        unsafe { malloc(total * core::mem::size_of::<*mut c_char>()) }
    }
    .cast::<*mut c_char>();
    if vector.is_null() {
        return WRDE_NOSPACE;
    }
    if !append {
        for i in 0..base {
            unsafe { *vector.add(i) = ptr::null_mut() };
        }
    }
    for (i, word) in found.iter().enumerate() {
        let copy = unsafe { malloc(word.len() + 1) }.cast::<c_char>();
        if copy.is_null() {
            for j in 0..i {
                unsafe { free((*vector.add(base + old_count + j)).cast()) };
            }
            unsafe { free(vector.cast()) };
            we.we_wordv = ptr::null_mut();
            we.we_wordc = 0;
            return WRDE_NOSPACE;
        }
        unsafe {
            copy.copy_from_nonoverlapping(word.as_ptr().cast(), word.len());
            *copy.add(word.len()) = 0;
            *vector.add(base + old_count + i) = copy;
        }
    }
    unsafe { *vector.add(base + old_count + found.len()) = ptr::null_mut() };
    we.we_wordv = vector;
    we.we_wordc = old_count + found.len();
    we.we_offs = offs;
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/wordfree.html>.
///
/// # Safety
/// `pwordexp` was filled by `wordexp`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wordfree(pwordexp: *mut wordexp_t) {
    let we = unsafe { &mut *pwordexp };
    if we.we_wordv.is_null() {
        return;
    }
    for i in 0..we.we_wordc {
        unsafe { free((*we.we_wordv.add(we.we_offs + i)).cast()) };
    }
    unsafe { free(we.we_wordv.cast()) };
    we.we_wordv = ptr::null_mut();
    we.we_wordc = 0;
}
