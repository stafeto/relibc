//! `crypt.h` implementation.
//!
//! Non-POSIX, see <https://www.man7.org/linux/man-pages/man3/crypt.3.html>.

use ::scrypt::password_hash::{Salt, SaltString};
use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use core::{cell::Cell, ptr};

use crate::{
    c_str::CStr,
    header::errno::{EINVAL, ENOMEM, ENOSYS},
    platform::{
        self,
        types::{c_char, c_int},
    },
};

// The most that a hash string may ask of one call: a string that asks for more
// is refused with EINVAL. The time of each limit stays within that of $6$ with
// its 9,999,999 rounds, and the memory within the heap of a process.

/// Iterations of $8$ (PBKDF2-SHA256).
const PBKDF2_ITERATIONS: u32 = 9_999_999;
/// Bytes of the work memory of $7$ (scrypt) and $argon2.
const WORK_MEMORY: u64 = 20 << 20;
/// N * r * p of $7$: the default of scrypt (N 2^14, r 8, p 1) is 2^17.
const SCRYPT_WORK: u64 = 1 << 22;
/// Kibibytes times passes of $argon2.
const ARGON2_WORK: u64 = 1 << 19;

/// Set when the process has no room for the work memory of a hash, so that
/// `crypt_r` reports ENOMEM.
#[thread_local]
static NO_MEMORY: Cell<bool> = Cell::new(false);

/// Whether the heap gives `bytes` at once, for $7$: the scrypt crate takes no
/// memory from its caller and allocates with no way to fail, so a request the
/// process cannot meet would end it. This is a look ahead only: the block is
/// freed before the hash allocates its own, and a thread that takes the memory
/// in between still ends the process.
fn room_for(bytes: u64) -> bool {
    let mut room: Vec<u8> = Vec::new();
    let given = usize::try_from(bytes).is_ok_and(|bytes| room.try_reserve_exact(bytes).is_ok());
    // The allocation is made: the compiler keeps a pointer that is looked at.
    core::hint::black_box(room.as_ptr());
    if !given {
        NO_MEMORY.set(true);
    }
    given
}

mod argon2;
mod md5;
mod pbkdf2;
mod scrypt;
mod sha;

use self::{
    argon2::crypt_argon2,
    md5::crypt_md5,
    pbkdf2::crypt_pbkdf2,
    scrypt::crypt_scrypt,
    sha::{
        ShaType::{Sha256, Sha512},
        crypt_sha,
    },
};

unsafe extern "C" {
    /// Traditional DES crypt of musl (src/c/crypt_des.c); "*" or "x" on a bad setting.
    fn __crypt_des(key: *const c_char, setting: *const c_char, output: *mut c_char) -> *mut c_char;
}

/// See <https://www.man7.org/linux/man-pages/man3/crypt.3.html>.
#[repr(C)]
pub struct crypt_data {
    initialized: c_int,
    buff: [c_char; 256],
}

impl crypt_data {
    #[expect(clippy::new_without_default)]
    pub const fn new() -> Self {
        crypt_data {
            initialized: 1,
            buff: [0; 256],
        }
    }
}

/// Set by `gen_salt` when the process has no generator, so that `crypt_r`
/// reports ENOSYS for the failure (the setting itself was fine).
#[thread_local]
static NO_ENTROPY: Cell<bool> = Cell::new(false);

/// A salt from the system's generator and from nothing else: a salt that
/// others can guess is no salt, and the caller's `rand` sequence stays as it
/// is. None, with `NO_ENTROPY` set, when the process has no generator.
fn gen_salt() -> Option<String> {
    let mut bytes = [0u8; Salt::RECOMMENDED_LENGTH];
    if crate::header::sys_random::fill(&mut bytes).is_err() {
        NO_ENTROPY.set(true);
        return None;
    }
    Some(SaltString::encode_b64(&bytes).ok()?.as_str().to_string())
}

/// See <https://www.man7.org/linux/man-pages/man3/crypt.3.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn crypt_r(
    key: *const c_char,
    setting: *const c_char,
    data: *mut crypt_data,
) -> *mut c_char {
    NO_ENTROPY.set(false);
    NO_MEMORY.set(false);
    if unsafe { (*data).initialized } == 0 {
        unsafe { *data = crypt_data::new() };
    }

    let key_ptr = key;
    let setting_ptr = setting;
    let key = unsafe { CStr::from_ptr(key) }.to_bytes();
    let Ok(setting) = unsafe { CStr::from_ptr(setting) }.to_str() else {
        platform::ERRNO.set(EINVAL);
        return ptr::null_mut();
    };

    // Every format that starts with '$' is made of ASCII; the parsers of the
    // formats cut the setting at byte offsets, so a wider byte is refused here.
    if setting.starts_with('$') && !setting.is_ascii() {
        platform::ERRNO.set(EINVAL);
        return ptr::null_mut();
    }

    let encoded = if setting.starts_with('$') {
        if setting.starts_with("$1$") {
            crypt_md5(key, setting)
        } else if setting.starts_with("$5$") {
            crypt_sha(key, setting, Sha256)
        } else if setting.starts_with("$6$") {
            crypt_sha(key, setting, Sha512)
        } else if setting.starts_with("$7$") {
            crypt_scrypt(key, setting)
        } else if setting.starts_with("$8$") {
            crypt_pbkdf2(key, setting)
        } else if setting.starts_with("$argon2") {
            crypt_argon2(key, setting)
        } else {
            // bcrypt ($2a$, $2b$, $2x$, $2y$) among them: there is no code
            // for it here.
            platform::ERRNO.set(EINVAL);
            return ptr::null_mut();
        }
    } else {
        // The Traditional DES of src/c/crypt_des.c: a setting of two characters
        // of the alphabet ./0-9A-Za-z, or an extended one that starts with '_'.
        let mut out = [0 as c_char; 21];
        let hashed = unsafe { __crypt_des(key_ptr, setting_ptr, out.as_mut_ptr()) };
        let text = unsafe { CStr::from_ptr(hashed) }.to_bytes();
        if text.first() == Some(&b'*') || text == b"x" {
            // The failure token of musl: a setting no table takes.
            platform::ERRNO.set(EINVAL);
            return ptr::null_mut();
        }
        core::str::from_utf8(text).ok().map(ToString::to_string)
    };

    if let Some(inner) = encoded {
        let bytes = inner.as_bytes();
        // The result and its NUL fit the buffer of the data.
        if bytes.len() + 1 > unsafe { (*data).buff.len() } {
            platform::ERRNO.set(EINVAL);
            return ptr::null_mut();
        }
        unsafe {
            let dst = (*data).buff.as_mut_ptr();
            ptr::copy_nonoverlapping(bytes.as_ptr().cast(), dst, bytes.len());
            *dst.add(bytes.len()) = 0;
            dst
        }
    } else {
        platform::ERRNO.set(if NO_ENTROPY.get() {
            ENOSYS
        } else if NO_MEMORY.get() {
            ENOMEM
        } else {
            EINVAL
        });
        ptr::null_mut()
    }
}
