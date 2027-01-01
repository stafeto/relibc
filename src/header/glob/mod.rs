//! `glob.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/glob.h.html>.

use core::ptr;

use alloc::{boxed::Box, vec::Vec};

use crate::{
    c_str::{CStr, CString},
    header::{
        dirent::{closedir, opendir, readdir},
        errno::{ENAMETOOLONG, ENOENT, ENOTDIR},
        fnmatch::{FNM_NOESCAPE, FNM_PERIOD, fnmatch, literal_name},
        limits::PATH_MAX,
        sys_stat::{S_IFDIR, S_IFLNK, S_IFMT, lstat, stat},
    },
    platform::{
        self,
        types::{c_char, c_int, c_uchar, c_void, size_t},
    },
};

// Cause glob() to return on error
pub const GLOB_ERR: c_int = 0x0001;
// Each pathname that is a directory that matches pattern has a slash appended
pub const GLOB_MARK: c_int = 0x0002;
// Do not sort returned pathnames
pub const GLOB_NOSORT: c_int = 0x0004;
// Add gl_offs amount of null pointers to the beginning of `gl_pathv`
pub const GLOB_DOOFFS: c_int = 0x0008;
// If pattern does not match, return a list containing only pattern
pub const GLOB_NOCHECK: c_int = 0x0010;
// Append generated pathnames to those previously obtained
pub const GLOB_APPEND: c_int = 0x0020;
// Disable backslash escaping
pub const GLOB_NOESCAPE: c_int = 0x0040;
// Allow wildcards to match '.' (GNU extension)
pub const GLOB_PERIOD: c_int = 0x0080;

// Attempt to allocate memory failed
pub const GLOB_NOSPACE: c_int = 1;
// Scan was stopped because GLOB_ERR was set or `errfunc` returned non-zero
pub const GLOB_ABORTED: c_int = 2;
// Pattern does not match any existing pathname, and GLOB_NOCHECK was not set
pub const GLOB_NOMATCH: c_int = 3;

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/glob.h.html>.
#[derive(Debug)]
#[repr(C)]
pub struct glob_t {
    // The members and their order are those of musl 1.2.5 (72 bytes).
    pub gl_pathc: size_t, // Count of paths matched by pattern (POSIX required field)
    pub gl_pathv: *mut *mut c_char, // Pointer to list of matched pathnames (POSIX required field)
    pub gl_offs: size_t,  // Slots to reserve at the beginning of gl_pathv (POSIX required field)
    __dummy1: c_int,

    // Opaque pointer to allocation data
    __opaque: *mut c_void, // Vec<*mut c_char>
    __dummy2: [*mut c_void; 4],
}

#[cfg(target_pointer_width = "64")]
const _: () = assert!(core::mem::size_of::<glob_t>() == 72);

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/glob.html>.
#[linkage = "weak"] // GNU prefers its own glob e.g. in Make
#[unsafe(no_mangle)]
pub unsafe extern "C" fn glob(
    pattern: *const c_char,
    flags: c_int,
    errfunc: Option<unsafe extern "C" fn(epath: *const c_char, eerrno: c_int) -> c_int>,
    pglob: *mut glob_t,
) -> c_int {
    if flags & GLOB_APPEND != GLOB_APPEND {
        unsafe {
            (*pglob).gl_pathc = 0;
            (*pglob).gl_pathv = ptr::null_mut();
            (*pglob).__opaque = ptr::null_mut();
            // globfree leaves the first gl_offs places alone.
            if flags & GLOB_DOOFFS != GLOB_DOOFFS {
                (*pglob).gl_offs = 0;
            }
        }
    }

    let glob_expr = unsafe { CStr::from_ptr(pattern) };

    // The slashes at the start stand in the results as the pattern has them.
    let expr = glob_expr.to_bytes();
    let root = expr.iter().take_while(|&&ch| ch == b'/').count();

    let mut pathv: Box<Vec<*mut c_char>>;
    if flags & GLOB_APPEND == GLOB_APPEND {
        pathv = unsafe { Box::from_raw((*pglob).__opaque.cast()) };
        pathv.pop(); // Remove NULL from end
    } else {
        pathv = Box::new(Vec::new());
        if flags & GLOB_DOOFFS == GLOB_DOOFFS {
            let gl_offs = unsafe { (*pglob).gl_offs };
            pathv.reserve(gl_offs);
            for _ in 0..gl_offs {
                pathv.push(ptr::null_mut());
            }
        }
    }

    let errfunc = match errfunc {
        Some(f) => f,
        None => default_errfunc,
    };

    // Do the globbing. A call that ends early keeps what it found before.
    let mut results: Vec<CString> = Vec::new();
    let mut return_value = if cfg!(feature = "break-glob-old-matching") && root == expr.len() {
        0
    } else if root == expr.len() {
        // Slashes alone name the root; the empty pattern names nothing.
        if root != 0 {
            results.push(glob_expr.to_owned_cstring());
        }
        0
    } else {
        inner_glob(&expr[..root], &expr[root..], flags, errfunc, &mut results)
            .err()
            .unwrap_or(0)
    };

    if results.is_empty() && return_value == 0 {
        if flags & GLOB_NOCHECK == GLOB_NOCHECK {
            results.push(glob_expr.to_owned_cstring());
        } else {
            return_value = GLOB_NOMATCH;
        }
    }

    // Handle GLOB_NOSORT
    if flags & GLOB_NOSORT != GLOB_NOSORT {
        results.sort();
    }

    unsafe {
        (*pglob).gl_pathc += results.len();
    }

    pathv.reserve_exact(results.len());
    pathv.extend(results.into_iter().map(CString::into_raw));

    // add terminating NULL
    pathv.reserve_exact(1);
    pathv.push(ptr::null_mut());
    unsafe {
        (*pglob).gl_pathv = pathv.as_ptr().cast_mut();
        (*pglob).__opaque = Box::into_raw(pathv).cast();
    }

    return_value
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/glob.html>.
#[linkage = "weak"] // GNU prefers its own glob e.g. in Make
#[unsafe(no_mangle)]
pub unsafe extern "C" fn globfree(pglob: *mut glob_t) {
    // Retake ownership
    if unsafe { !(*pglob).__opaque.is_null() } {
        let pathv: Box<Vec<*mut c_char>> = unsafe { Box::from_raw((*pglob).__opaque.cast()) };
        for (idx, path) in pathv.into_iter().enumerate() {
            if unsafe { idx < (*pglob).gl_offs } {
                continue;
            }
            if !path.is_null() {
                unsafe {
                    drop(CString::from_raw(path));
                }
            }
        }
        unsafe {
            (*pglob).gl_pathv = ptr::null_mut();
            // A second globfree has nothing to free.
            (*pglob).__opaque = ptr::null_mut();
        }
    }
}

type GlobErrorFunc = unsafe extern "C" fn(epath: *const c_char, eerrno: c_int) -> c_int;

struct DirEntry {
    name: CString,
    d_type: c_uchar,
}

const DT_UNKNOWN: c_uchar = 0; // From dirent.h
const DT_DIR: c_uchar = 4;
const DT_LNK: c_uchar = 10;

unsafe extern "C" fn default_errfunc(_epath: *const c_char, _eerrno: c_int) -> c_int {
    0
}

/// The entries of the directory `path`, which is empty for the current one, without "." and "..".
/// A directory that cannot be opened or read goes to `errfunc`.
fn list_dir(path: &[u8], flags: c_int, errfunc: GlobErrorFunc) -> Result<Vec<DirEntry>, c_int> {
    let old_errno = platform::ERRNO.get();
    let mut results: Vec<DirEntry> = Vec::new();
    // The slashes that followed the directory in the pattern are no part of its name.
    let mut length = path.len();
    while length > 1 && path[length - 1] == b'/' {
        length -= 1;
    }
    let path = if length == 0 {
        c_string(b".")
    } else {
        c_string(&path[..length])
    };
    let dir = unsafe { opendir(path.as_ptr()) };

    if dir.is_null() {
        let new_errno = platform::ERRNO.get();
        platform::ERRNO.set(old_errno);
        report(&CStr::borrow(&path), new_errno, flags, errfunc)?;
        return Ok(results);
    }

    loop {
        // NULL with errno set is an error of readdir; what the entries before left in errno
        // is not.
        platform::ERRNO.set(0);
        let entry = unsafe { readdir(&mut *dir) };
        if entry.is_null() {
            break;
        }

        let name = unsafe { CStr::from_ptr((*entry).d_name.as_ptr()).to_owned_cstring() };

        if name.as_bytes() == b"." || name.as_bytes() == b".." {
            continue;
        }

        let d_type = unsafe { (*entry).d_type };
        results.push(DirEntry { name, d_type });
    }

    // Check if entry == NULL because of an error
    let errno = platform::ERRNO.get();

    unsafe { closedir(Box::from_raw(dir)) };

    // Restore the old errno
    platform::ERRNO.set(old_errno);

    if errno != 0 {
        report(&CStr::borrow(&path), errno, flags, errfunc)?;
    }

    Ok(results)
}

fn c_string(path: &[u8]) -> CString {
    // The paths are made of names and of parts of the pattern: none holds a NUL.
    CString::new(path.to_vec()).unwrap()
}

/// `path` followed by `more`.
fn join(path: &[u8], more: &[u8]) -> Vec<u8> {
    let mut joined = path.to_vec();
    joined.extend_from_slice(more);
    joined
}

/// Tells `errfunc` that the lookup of `path` failed with `errno`.
fn report(path: &CStr, errno: c_int, flags: c_int, errfunc: GlobErrorFunc) -> Result<(), c_int> {
    if unsafe { errfunc(path.as_ptr(), errno) } != 0 || flags & GLOB_ERR == GLOB_ERR {
        Err(GLOB_ABORTED)
    } else {
        Ok(())
    }
}

/// Whether `path` leads to a directory, a symbolic link followed. A failure is no error here.
fn leads_to_directory(path: &[u8]) -> bool {
    let old_errno = platform::ERRNO.get();
    let mut info = stat::default();
    let path = c_string(path);
    let found = unsafe { stat(path.as_ptr(), ptr::from_mut(&mut info)) } == 0;
    platform::ERRNO.set(old_errno);
    found && info.st_mode & S_IFMT == S_IFDIR
}

/// The match of the last component `path` of a pattern, looked up without reading the directory
/// that holds it. A name that is not there matches nothing; every other failure of the lookup
/// goes to `errfunc`. A symbolic link matches whether or not it leads anywhere: where it leads is
/// asked for GLOB_MARK alone.
fn look_up(path: &[u8], flags: c_int, errfunc: GlobErrorFunc) -> Result<Option<CString>, c_int> {
    let old_errno = platform::ERRNO.get();
    let mut info = stat::default();
    let path = c_string(path);
    if unsafe { lstat(path.as_ptr(), ptr::from_mut(&mut info)) } != 0 {
        let errno = platform::ERRNO.get();
        platform::ERRNO.set(old_errno);
        if !matches!(errno, ENOENT | ENOTDIR) {
            report(&CStr::borrow(&path), errno, flags, errfunc)?;
        }
        return Ok(None);
    }
    platform::ERRNO.set(old_errno);
    let directory = match info.st_mode & S_IFMT {
        S_IFDIR => true,
        S_IFLNK if flags & GLOB_MARK == GLOB_MARK => leads_to_directory(path.as_bytes()),
        _ => false,
    };
    if flags & GLOB_MARK == GLOB_MARK && directory {
        let mut marked = path.into_bytes();
        marked.push(b'/');
        return Ok(Some(c_string(&marked)));
    }
    Ok(Some(path))
}

/// Whether the directory that the rest of a pattern, or the slash after it, asks for is at
/// `path`: a failed lookup other than for a name that is not there goes to `errfunc`.
fn enter(path: &[u8], flags: c_int, errfunc: GlobErrorFunc) -> Result<bool, c_int> {
    let old_errno = platform::ERRNO.get();
    let mut info = stat::default();
    let path = c_string(path);
    let failed = unsafe { stat(path.as_ptr(), ptr::from_mut(&mut info)) } != 0;
    let errno = platform::ERRNO.get();
    platform::ERRNO.set(old_errno);
    if !failed {
        Ok(info.st_mode & S_IFMT == S_IFDIR)
    } else {
        if !matches!(errno, ENOENT | ENOTDIR) {
            report(&CStr::borrow(&path), errno, flags, errfunc)?;
        }
        Ok(false)
    }
}

/// A directory that `inner_glob` has yet to go through: `path` and the slashes `separator` after
/// it, and the part of the pattern that is matched below them.
struct Pending<'a> {
    path: Vec<u8>,
    separator: &'a [u8],
    expr: &'a [u8],
    /// The path names a link, or its type is unknown: look whether it leads to a directory.
    look: bool,
}

/// Adds to `found` the matches of `expr`, which begins with no slash, below the directory `dir`:
/// empty for the current one, else ending in a slash. The directories yet to go through wait on a
/// list, the next one last: a pattern of many components takes no more of the stack than a short
/// one.
fn inner_glob(
    dir: &[u8],
    expr: &[u8],
    flags: c_int,
    errfunc: GlobErrorFunc,
    found: &mut Vec<CString>,
) -> Result<(), c_int> {
    let mut pending = Vec::new();
    pending.push(Pending {
        path: dir.to_vec(),
        separator: b"",
        expr,
        look: false,
    });
    while let Some(next) = pending.pop() {
        if next.look && !enter(&next.path, flags, errfunc)? {
            continue;
        }
        let from = pending.len();
        let dir = join(&next.path, next.separator);
        walk(dir, next.expr, flags, errfunc, found, &mut pending)?;
        // The matches of one component are gone through in the order of the listing.
        pending[from..].reverse();
    }
    Ok(())
}

/// Matches `expr` below `dir` up to its first wildcard component, and leaves the directories
/// that component matches on `pending`.
fn walk<'a>(
    mut dir: Vec<u8>,
    mut expr: &'a [u8],
    flags: c_int,
    errfunc: GlobErrorFunc,
    found: &mut Vec<CString>,
    pending: &mut Vec<Pending<'a>>,
) -> Result<(), c_int> {
    loop {
        // The walk ends where the path passes PATH_MAX.
        if dir.len() >= PATH_MAX {
            let path = c_string(&dir);
            return report(&CStr::borrow(&path), ENAMETOOLONG, flags, errfunc);
        }

        // The first component ends at the first '/' that no backslash escapes. A backslash is an
        // ordinary character in brackets.
        let mut in_bracket = false;
        let mut escaped = false;
        let mut end = expr.len();

        for (at, &ch) in expr.iter().enumerate() {
            if ch == b'/' && !escaped {
                end = at;
                break;
            }

            if ch == b'[' && !escaped {
                in_bracket = true;
            } else if ch == b']' {
                in_bracket = false;
            }

            escaped =
                ch == b'\\' && !in_bracket && !escaped && (flags & GLOB_NOESCAPE != GLOB_NOESCAPE);
        }

        let component = &expr[..end];
        // The slashes after it ask for a directory and stand in the results as they are.
        let slashes = expr[end..].iter().take_while(|&&ch| ch == b'/').count();
        let mut separator = &expr[end..end + slashes];
        let rest = &expr[end + slashes..];
        if cfg!(feature = "break-glob-old-matching") && rest.is_empty() {
            separator = &expr[expr.len()..];
        }
        let last = separator.is_empty();

        let mut fnmatch_flags = 0;
        if flags & GLOB_NOESCAPE == GLOB_NOESCAPE {
            fnmatch_flags |= FNM_NOESCAPE;
        }
        // A leading period is matched by a wildcard with GLOB_PERIOD alone.
        if (flags & GLOB_PERIOD == GLOB_PERIOD) == cfg!(feature = "break-glob-old-matching") {
            fnmatch_flags |= FNM_PERIOD;
        }

        let name = if cfg!(feature = "break-glob-reads-parents") {
            None
        } else {
            literal_name(component, fnmatch_flags)
        };

        if let Some(name) = name {
            // A component with no special character names its file. The directory above it is
            // looked through and never read, so the right to search it is enough.
            let path = join(&dir, &name);
            if last {
                found.extend(look_up(&path, flags, errfunc)?);
                return Ok(());
            }
            // "." and ".." are in every directory: what follows them speaks for itself.
            let dots = !rest.is_empty() && (name == b"." || name == b"..");
            if dots || enter(&path, flags, errfunc)? {
                let path = join(&path, separator);
                if rest.is_empty() {
                    found.push(c_string(&path));
                } else {
                    dir = path;
                    expr = rest;
                    continue;
                }
            }
        } else {
            let pattern = c_string(component);
            for entry in list_dir(&dir, flags, errfunc)? {
                if unsafe { fnmatch(pattern.as_ptr(), entry.name.as_ptr(), fnmatch_flags) } != 0 {
                    continue;
                }
                let mut path = join(&dir, entry.name.as_bytes());
                let link = matches!(entry.d_type, DT_LNK | DT_UNKNOWN);
                if last {
                    if flags & GLOB_MARK == GLOB_MARK
                        && (entry.d_type == DT_DIR || link && leads_to_directory(&path))
                    {
                        path.push(b'/');
                    }
                    found.push(c_string(&path));
                    continue;
                }
                if !(entry.d_type == DT_DIR || link) {
                    continue;
                }
                if !rest.is_empty() {
                    pending.push(Pending {
                        path,
                        separator,
                        expr: rest,
                        look: link,
                    });
                } else if !link || enter(&path, flags, errfunc)? {
                    path.extend_from_slice(separator);
                    found.push(c_string(&path));
                }
            }
        }

        // The errfunc of a directory that cannot be read has had its call: a pattern that finds
        // nothing is no error. The break below shows with break-glob-reads-parents alone: by
        // itself a component with no special character goes on in the loop, past this line.
        if cfg!(feature = "break-glob-old-matching") && found.is_empty() && !rest.is_empty() {
            let path = c_string(&join(&dir, component));
            report(&CStr::borrow(&path), ENOENT, flags, errfunc)?;
        }

        return Ok(());
    }
}
