//! `regex.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/regex.h.html>.

use crate::{
    header::string::strlen,
    platform::types::{c_char, c_int, c_void, size_t, ssize_t},
};
use alloc::{borrow::Cow, boxed::Box};
use core::{ptr, slice};
use posix_regex::{PosixRegex, PosixRegexBuilder, compile::Error as CompileError, tree::Tree};

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/regex.h.html>.
pub type regoff_t = ssize_t;

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/regex.h.html>.
#[repr(C)]
pub struct regex_t {
    // The members and their order are those of musl 1.2.5 (64 bytes):
    // `re_nsub` is the one public member.
    re_nsub: size_t,
    // Points to a posix_regex::Tree
    ptr: *mut c_void,
    cflags: c_int,
    __padding: [*mut c_void; 5],
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(core::mem::size_of::<regex_t>() == 64);

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/regex.h.html>.
#[repr(C)]
pub struct regmatch_t {
    rm_so: regoff_t,
    rm_eo: regoff_t,
}

// The flags and the codes are those of musl 1.2.5 (series 0.10).
pub const REG_EXTENDED: c_int = 1;
pub const REG_ICASE: c_int = 2;
pub const REG_NEWLINE: c_int = 4;
pub const REG_NOSUB: c_int = 8;
pub const REG_MINIMAL: c_int = 64;
/// The BSD extension: the search covers `pmatch[0].rm_so` up to `pmatch[0].rm_eo`.
pub const REG_STARTEND: c_int = 128;

/// Flags of `regexec` (the flags above are those of `regcomp`).
pub const REG_NOTBOL: c_int = 1;
pub const REG_NOTEOL: c_int = 2;

pub const REG_OK: c_int = 0;
pub const REG_NOMATCH: c_int = 1;
pub const REG_BADPAT: c_int = 2;
pub const REG_ECOLLATE: c_int = 3;
pub const REG_ECTYPE: c_int = 4;
pub const REG_EESCAPE: c_int = 5;
pub const REG_ESUBREG: c_int = 6;
pub const REG_EBRACK: c_int = 7;
pub const REG_EPAREN: c_int = 8;
pub const REG_EBRACE: c_int = 9;
pub const REG_BADBR: c_int = 10;
pub const REG_ERANGE: c_int = 11;
pub const REG_ESPACE: c_int = 12;
pub const REG_BADRPT: c_int = 13;
pub const REG_ENOSYS: c_int = -1;

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/regcomp.html>.
#[unsafe(no_mangle)]
#[linkage = "weak"] // redefined in GIT
pub unsafe extern "C" fn regcomp(out: *mut regex_t, pat: *const c_char, cflags: c_int) -> c_int {
    let pat = unsafe { slice::from_raw_parts(pat.cast::<u8>(), strlen(pat)) };
    let res = PosixRegexBuilder::new(pat)
        .with_default_classes()
        .extended(cflags & REG_EXTENDED == REG_EXTENDED)
        .compile_tokens();

    match res {
        Ok(branches) => {
            let re_nsub = PosixRegex::new(Cow::Borrowed(&branches)).count_groups() - 1;
            unsafe {
                *out = regex_t {
                    ptr: Box::into_raw(Box::new(branches)).cast::<c_void>(),

                    cflags,
                    re_nsub,
                    __padding: [core::ptr::null_mut(); 5],
                }
            };
            0
        }
        Err(
            CompileError::EmptyRepetition
            | CompileError::IntegerOverflow
            | CompileError::IllegalRange,
        ) => REG_BADBR,
        Err(CompileError::UnclosedRepetition) => REG_EBRACE,
        Err(CompileError::LeadingRepetition) => REG_BADRPT,
        Err(CompileError::UnknownCollation) => REG_ECOLLATE,
        Err(CompileError::UnclosedGroup) => REG_EPAREN,
        Err(CompileError::UnknownClass(_)) => REG_ECTYPE,
        Err(_) => REG_BADPAT,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/regfree.html>.
#[unsafe(no_mangle)]
#[linkage = "weak"] // redefined in GIT
pub unsafe extern "C" fn regfree(regex: *mut regex_t) {
    unsafe { drop(Box::from_raw((*regex).ptr.cast::<Tree>())) };
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/regexec.html>.
#[unsafe(no_mangle)]
#[linkage = "weak"] // redefined in GIT
pub unsafe extern "C" fn regexec(
    regex: *const regex_t,
    input: *const c_char,
    nmatch: size_t,
    pmatch: *mut regmatch_t,
    eflags: c_int,
) -> c_int {
    let regex = unsafe { &*regex };

    // The flags of regcomp and those of regexec have values of their own
    // (REG_EXTENDED and REG_NOTBOL are both 1).
    let flags = regex.cflags;

    let mut begin = 0;
    let len = if eflags & REG_STARTEND == REG_STARTEND && !pmatch.is_null() {
        let (so, eo) = unsafe { ((*pmatch).rm_so, (*pmatch).rm_eo) };
        if so < 0 || so > eo {
            return REG_NOMATCH;
        }
        begin = so as usize;
        eo as usize
    } else {
        unsafe { strlen(input) }
    };
    let input = unsafe { slice::from_raw_parts(input.cast::<u8>(), len) };
    let branches = unsafe { &*(regex.ptr.cast::<Tree>()) };

    let matches = PosixRegex::new(Cow::Borrowed(branches))
        .case_insensitive(flags & REG_ICASE == REG_ICASE)
        .newline(flags & REG_NEWLINE == REG_NEWLINE)
        .no_start(eflags & REG_NOTBOL == REG_NOTBOL)
        .no_end(eflags & REG_NOTEOL == REG_NOTEOL)
        .start_at(begin)
        .matches(input, Some(1));

    if !matches.is_empty() && flags & REG_NOSUB != REG_NOSUB && !pmatch.is_null() && nmatch > 0 {
        let first = &matches[0];

        for i in 0..nmatch {
            let (start, end) = first.get(i).and_then(|&range| range).unwrap_or((!0, !0));
            unsafe {
                *pmatch.add(i) = regmatch_t {
                    rm_so: start as regoff_t,
                    rm_eo: end as regoff_t,
                }
            };
        }
    }

    if matches.is_empty() { REG_NOMATCH } else { 0 }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/regerror.html>.
#[unsafe(no_mangle)]
#[linkage = "weak"] // redefined in GIT
pub extern "C" fn regerror(
    code: c_int,
    _regex: *const regex_t,
    out: *mut c_char,
    max: size_t,
) -> size_t {
    let string = match code {
        REG_OK => "No error\0",
        REG_NOMATCH => "No match\0",
        REG_BADPAT => "Invalid regexp\0",
        REG_ECOLLATE => "Unknown collating element\0",
        REG_ECTYPE => "Unknown character class name\0",
        REG_EESCAPE => "Trailing backslash\0",
        REG_ESUBREG => "Invalid back reference\0",
        REG_EBRACK => "Missing ']'\0",
        REG_ENOSYS => "Unsupported operation\0",
        REG_EPAREN => "Missing ')'\0",
        REG_EBRACE => "Missing '}'\0",
        REG_BADBR => "Invalid contents of {}\0",
        REG_ERANGE => "Invalid character range\0",
        REG_ESPACE => "Out of memory\0",
        REG_BADRPT => "Repetition not preceded by valid expression\0",
        _ => "Unknown error\0",
    };

    unsafe {
        ptr::copy_nonoverlapping(string.as_ptr(), out.cast::<u8>(), string.len().min(max));
    }

    string.len()
}
