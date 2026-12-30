//! `stdlib.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/stdlib.h.html>.

use core::{convert::TryFrom, mem, ptr, slice};
use rand::{
    SeedableRng,
    distr::{Distribution, Uniform},
};
use rand_xorshift::XorShiftRng;

use crate::{
    c_str::CStr,
    casting::ByteLiteral,
    error::{Errno, ResultExt},
    header::{
        ctype,
        errno::{self, *},
        fcntl::{O_ACCMODE, O_CREAT, O_EXCL, O_RDWR, open},
        limits,
        stdio::flush_io_streams,
        stdlib::sort::{QsortContext, QsortRContext},
        string::{strlen, strncmp},
        sys_ioctl::{TIOCGPTN, TIOCSPTLCK, ioctl_ptr as ioctl},
        unistd::{self, _SC_PAGESIZE, sysconf},
        wchar::*,
    },
    ld_so,
    out::Out,
    platform::{
        self, Pal, Sys,
        types::{
            c_char, c_double, c_float, c_int, c_long, c_longlong, c_uint, c_ulong, c_ulonglong,
            c_ushort, c_void, size_t, uintptr_t, wchar_t,
        },
    },
    raw_cell::RawCell,
    sync::Once,
};

pub(crate) mod caller;
mod rand48;
mod random;
mod sort;

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/stdlib.h.html>.
pub const EXIT_FAILURE: c_int = 1;
/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/stdlib.h.html>.
pub const EXIT_SUCCESS: c_int = 0;
/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/stdlib.h.html>.
pub const RAND_MAX: c_int = 2_147_483_647;

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/stdlib.h.html>.
//Maximum number of bytes in a multibyte character in any locale; the header's
//MB_CUR_MAX is a call of `__ctype_get_mb_cur_max`.
/// cbindgen:ignore
pub const MB_CUR_MAX: c_int = 4;

/// Maximum number of bytes in a multibyte character for the current locale
/// (what musl's `MB_CUR_MAX` expands to): 1 in the locale "C", 4 in a UTF-8 one.
#[unsafe(no_mangle)]
pub extern "C" fn __ctype_get_mb_cur_max() -> size_t {
    if crate::header::locale::ctype_is_utf8() {
        MB_CUR_MAX as size_t
    } else {
        1
    }
}
/// Actually specified for `limits.h`?
//Maximum number of bytes in a multibyte characters for any locale
pub const MB_LEN_MAX: c_int = 4;

static AT_QUICK_EXIT_FUNCS: RawCell<[Option<extern "C" fn()>; 32]> = RawCell::new([None; 32]);
static L64A_BUFFER: RawCell<[c_char; 7]> = RawCell::new([0; 7]); // up to 6 digits plus null terminator
static mut RNG: Option<XorShiftRng> = None;

// TODO: This could be const fn, but the trait system won't allow that.
static RNG_SAMPLER: Once<Uniform<c_int>> = Once::new();

/// The generator of `rand` for `seed`: each of its four words is the seed.
fn seeded_rng(seed: c_uint) -> XorShiftRng {
    let mut bytes = [0; 16];
    for word in bytes.chunks_exact_mut(4) {
        word.copy_from_slice(&seed.to_le_bytes());
    }
    XorShiftRng::from_seed(bytes)
}

fn rng_sampler() -> &'static Uniform<c_int> {
    RNG_SAMPLER.call_once(|| Uniform::new_inclusive(0, RAND_MAX).expect("within bounds"))
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/_Exit.html>.
#[unsafe(no_mangle)]
pub extern "C" fn _Exit(status: c_int) -> ! {
    unistd::_exit(status);
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/a64l.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn a64l(s: *const c_char) -> c_long {
    // Early return upon null pointer argument
    if s.is_null() {
        return 0;
    }

    // POSIX says only the low-order 32 bits are used.
    let mut l: i32 = 0;

    // Handle up to 6 input characters (excl. null terminator)
    for i in 0..6 {
        let digit_char = unsafe { *s.offset(i) };

        let digit_value = match digit_char {
            0 => break, // Null terminator encountered
            46..=57 => {
                // ./0123456789 represents values 0 to 11. b'.' == 46
                digit_char - 46
            }
            65..=90 => {
                // A-Z for values 12 to 37. b'A' == 65, 65-12 == 53
                digit_char - 53
            }
            97..=122 => {
                // a-z for values 38 to 63. b'a' == 97, 97-38 == 59
                digit_char - 59
            }
            _ => return 0, // Early return for anything else
        };

        l |= i32::from(digit_value) << (6 * i);
    }

    c_long::from(l)
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/abort.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn abort() -> ! {
    // stafeto: SIGABRT through the platform runs a handler or ends the
    // process with status 134; when a handler returns, the process ends
    // with that status all the same.
    #[cfg(stafeto)]
    {
        use crate::platform::{Pal, PalSignal, Sys};
        let _ = Sys::raise(crate::header::signal::SIGABRT as c_int);
        Sys::exit(134);
    }
    #[cfg(not(stafeto))]
    core::intrinsics::abort();
}

/// The canary of the stack protector. It has no value of its own: the start
/// of the process sets it (`init_stack_guard` in `start.rs`) before any code
/// that uses the protector runs, from AT_RANDOM or from `getrandom`, and a
/// process that has neither ends. The low byte is zero, so a string copy
/// stops at the canary.
#[unsafe(no_mangle)]
pub static mut __stack_chk_guard: uintptr_t = 0;

/// Sets the canary of the stack protector, once, at the start of the process.
///
/// # Safety
/// Called before any other thread runs and before the first function that
/// uses the stack protector.
pub(crate) unsafe fn set_stack_guard(value: uintptr_t) {
    unsafe { (&raw mut __stack_chk_guard).write_volatile(value) };
}

#[unsafe(no_mangle)]
unsafe extern "C" fn __stack_chk_fail() -> ! {
    // The process may be in a bad state: the line goes out with the write
    // call, with no buffer and no lock.
    crate::start::write_stderr(b"stack smashing detected\n");
    unsafe { abort() };
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/abs.html>.
#[unsafe(no_mangle)]
pub extern "C" fn abs(i: c_int) -> c_int {
    i.abs()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/aligned_alloc.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn aligned_alloc(alignment: size_t, size: size_t) -> *mut c_void {
    if alignment == 0 || !size.is_multiple_of(alignment) {
        platform::ERRNO.set(EINVAL);
        return ptr::null_mut();
    }
    /* The size-is-multiple-of-alignment requirement is the only
     * difference between aligned_alloc() and memalign(). */
    #[expect(deprecated)]
    unsafe {
        memalign(alignment, size)
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/at_quick_exit.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn at_quick_exit(func: Option<extern "C" fn()>) -> c_int {
    for i in 0..unsafe { AT_QUICK_EXIT_FUNCS.unsafe_ref().len() } {
        if unsafe { AT_QUICK_EXIT_FUNCS.unsafe_ref() }[i].is_none() {
            (unsafe { AT_QUICK_EXIT_FUNCS.unsafe_mut() })[i] = func;
            return 0;
        }
    }

    1
}

/// The function of `atexit` behind `__cxa_atexit`'s signature.
extern "C" fn call_atexit_function(function: *mut c_void) {
    // SAFETY: `atexit` registered a function pointer as the argument.
    let function: extern "C" fn() = unsafe { mem::transmute(function) };
    function();
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/atexit.html>.
///
/// The functions share one list with the destructors of static objects that
/// `__cxa_atexit` registers, so that `exit` runs both in the reverse order of
/// their registration, as C++ requires. The list has no fixed size.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn atexit(func: Option<extern "C" fn()>) -> c_int {
    let Some(func) = func else {
        return 0;
    };
    unsafe {
        crate::cxa::__cxa_atexit(
            Some(call_atexit_function),
            func as *mut c_void,
            ptr::null_mut(),
        )
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/atof.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn atof(s: *const c_char) -> c_double {
    unsafe { strtod(s, ptr::null_mut()) }
}

fn dec_num_from_ascii<T: From<u8> + core::ops::Mul<Output = T> + core::ops::Sub<Output = T>>(
    mut s: CStr,
) -> T {
    s = s.trim_start_whitespace();

    let neg_sign = match s.split_first() {
        Some((b'-', rest)) => {
            s = rest;
            true
        }
        Some((b'+', rest)) => {
            s = rest;
            false
        }
        _ => false,
    };

    let mut n = T::from(0_u8);
    while let Some((digit, rest)) = s.split_first()
        && ctype::isdigit(digit.into()) != 0
    {
        n = T::from(10) * n - T::from(digit - b'0');
        s = rest;
    }

    if neg_sign { n } else { T::from(0) - n }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/atoi.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn atoi(s: *const c_char) -> c_int {
    dec_num_from_ascii::<c_int>(unsafe { CStr::from_ptr(s) })
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/atol.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn atol(s: *const c_char) -> c_long {
    dec_num_from_ascii::<c_long>(unsafe { CStr::from_ptr(s) })
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/atol.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn atoll(s: *const c_char) -> c_longlong {
    dec_num_from_ascii::<c_longlong>(unsafe { CStr::from_ptr(s) })
}

unsafe extern "C" fn void_cmp(a: *const c_void, b: *const c_void) -> c_int {
    (unsafe { *(a.cast::<i32>()) }) - unsafe { *(b.cast::<i32>()) } as c_int
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/bsearch.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn bsearch(
    key: *const c_void,
    base: *const c_void,
    nel: size_t,
    width: size_t,
    compar: Option<unsafe extern "C" fn(*const c_void, *const c_void) -> c_int>,
) -> *mut c_void {
    let mut start = base;
    let mut len = nel;
    let cmp_fn = compar.unwrap_or(void_cmp);
    while len > 0 {
        let med = (start as size_t + (len >> 1) * width) as *const c_void;
        let diff = unsafe { cmp_fn(key, med) };
        if diff == 0 {
            return med.cast_mut();
        } else if diff > 0 {
            start = (med as usize + width) as *const c_void;
            len -= 1;
        }
        len >>= 1;
    }
    ptr::null_mut()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/calloc.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(nelem: size_t, elsize: size_t) -> *mut c_void {
    //Handle possible integer overflow in size calculation
    match nelem.checked_mul(elsize) {
        Some(size) => {
            /* If allocation fails here, errno setting will be handled
             * by malloc() */
            let ptr = unsafe { malloc(size) };
            if !ptr.is_null() {
                unsafe { ptr.write_bytes(0, size) };
            }
            ptr
        }
        None => {
            // For overflowing multiplication, we have to set errno here
            platform::ERRNO.set(ENOMEM);
            ptr::null_mut()
        }
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/div.html>.
#[repr(C)]
pub struct div_t {
    quot: c_int,
    rem: c_int,
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/div.html>.
#[unsafe(no_mangle)]
pub extern "C" fn div(numer: c_int, denom: c_int) -> div_t {
    div_t {
        quot: numer / denom,
        rem: numer % denom,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/drand48.html>.
///
/// # Panics
/// Panics if the function is unable to obtain a lock on the generator's global
/// state.
#[unsafe(no_mangle)]
pub extern "C" fn drand48() -> c_double {
    let params = rand48::params();
    let mut xsubi = rand48::xsubi_lock();
    *xsubi = params.step(*xsubi);
    xsubi.get_f64()
}

/// See <https://pubs.opengroup.org/onlinepubs/009695399/functions/ecvt.html>.
///
/// # Deprecation
/// The `ecvt()` function was marked as legacy in the Open Group Base
/// Specifications Issue 6, and the function was removed in Issue 7.
#[deprecated]
// #[unsafe(no_mangle)]
#[expect(unused_variables, reason = "function not yet implemented")]
pub extern "C" fn ecvt(
    value: c_double,
    ndigit: c_int,
    decpt: *mut c_int,
    sign: *mut c_int,
) -> *mut c_char {
    unimplemented!();
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/drand48.html>.
///
/// # Safety
/// The caller must ensure that `xsubi` is convertible to a
/// `&mut [c_ushort; 3]`.
///
/// # Panics
/// Panics if the function is unable to obtain a lock on the generator's global
/// state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn erand48(xsubi: *mut c_ushort) -> c_double {
    let params = rand48::params();
    let xsubi_mut: &mut [c_ushort; 3] =
        unsafe { slice::from_raw_parts_mut(xsubi, 3).try_into().unwrap() };
    let new_xsubi_value = params.step(xsubi_mut.into());
    *xsubi_mut = new_xsubi_value.into();
    new_xsubi_value.get_f64()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/exit.html>.
///
/// Causes normal process termination to occur.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn exit(status: c_int) -> ! {
    unsafe extern "C" {
        static __fini_array_start: extern "C" fn();
        static __fini_array_end: extern "C" fn();
    }

    // The thread-local objects of the calling thread go first, then the
    // functions of atexit and the destructors of the static objects, newest
    // first (C++: [basic.start.term]).
    unsafe { crate::cxa::__cxa_thread_finalize() };
    unsafe { crate::cxa::__cxa_finalize(ptr::null_mut()) };

    // Look for the neighbor functions in memory until the end
    let mut f = core::ptr::from_ref(unsafe { &__fini_array_end });
    while f > &raw const __fini_array_start {
        f = unsafe { f.sub(1) };
        (unsafe { *f })();
    }

    // A dynamically linked program: its DT_FINI_ARRAY, backwards, after the
    // atexit functions (the array above is the library's own).
    #[cfg(stafeto)]
    {
        use core::sync::atomic::Ordering;
        let start = crate::start::PROGRAM_FINI.0.load(Ordering::Relaxed) as *const extern "C" fn();
        let mut count = crate::start::PROGRAM_FINI.1.load(Ordering::Relaxed);
        while count > 0 {
            count -= 1;
            (unsafe { *start.add(count) })();
        }
    }

    unsafe { ld_so::fini() };

    // No request of cancellation takes this thread from here on: it would die
    // with the locks of the streams, and the next exit would wait for them.
    #[cfg(stafeto)]
    let _ = crate::platform::sys::set_cancel_state(crate::header::pthread::PTHREAD_CANCEL_DISABLE);
    // The streams are flushed and locked first: a thread that a request of
    // cancellation reaches inside a write would die with the lock of its
    // stream, and the flush would wait for it for good.
    unsafe { flush_io_streams() };

    unsafe { crate::pthread::terminate_from_main_thread() };

    Sys::exit(status);
}

/// See <https://pubs.opengroup.org/onlinepubs/009695399/functions/ecvt.html>.
///
/// # Deprecation
/// The `fcvt()` function was marked as legacy in the Open Group Base
/// Specifications Issue 6, and the function was removed in Issue 7.
#[deprecated]
// #[unsafe(no_mangle)]
#[expect(unused_variables, reason = "function not yet implemented")]
pub extern "C" fn fcvt(
    value: c_double,
    ndigit: c_int,
    decpt: *mut c_int,
    sign: *mut c_int,
) -> *mut c_char {
    unimplemented!();
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/free.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(ptr: *mut c_void) {
    unsafe { platform::free(ptr) };
}

/// See <https://pubs.opengroup.org/onlinepubs/009695399/functions/ecvt.html>.
///
/// # Deprecation
/// The `gcvt()` function was marked as legacy in the Open Group Base
/// Specifications Issue 6, and the function was removed in Issue 7.
#[deprecated]
// #[unsafe(no_mangle)]
#[expect(unused_variables, reason = "function not yet implemented")]
pub extern "C" fn gcvt(value: c_double, ndigit: c_int, buf: *mut c_char) -> *mut c_char {
    unimplemented!();
}

unsafe fn find_env(search: *const c_char) -> Option<(usize, *mut c_char)> {
    for (i, mut item) in platform::environ_iter().enumerate() {
        let mut search = search;
        loop {
            let end_of_query =
                unsafe { *search } == 0 || unsafe { *search } == ByteLiteral::cast_cchar(b'=');
            if unsafe { *item } == 0 {
                //TODO: environ has an item without value, is this a problem?
                break;
            }
            if unsafe { *item } == ByteLiteral::cast_cchar(b'=') || end_of_query {
                if unsafe { *item } == ByteLiteral::cast_cchar(b'=') && end_of_query {
                    // Both keys env here
                    return Some((i, unsafe { item.add(1) }));
                } else {
                    break;
                }
            }

            if unsafe { *item } != unsafe { *search } {
                break;
            }

            item = unsafe { item.add(1) };
            search = unsafe { search.add(1) };
        }
    }

    None
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/secure_getenv.html>.
///
/// The environment is not consulted by a program that runs with the privileges
/// of another user than the one who started it, or that started in the secure
/// mode (AT_SECURE of the auxiliary vector, as `setlocale` reads it).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn secure_getenv(name: *const c_char) -> *mut c_char {
    // The IDs are asked for a variable that is set, so that a lookup of an
    // unset one costs what getenv costs.
    let value = unsafe { getenv(name) };
    if value.is_null() || secure_execution() {
        return ptr::null_mut();
    }
    value
}

/// Whether the caller of the program may differ from the one whose rights it
/// uses: the start was in the secure mode, or a real ID differs from the
/// effective one. errno is kept.
pub(crate) fn secure_execution() -> bool {
    use crate::header::unistd::{getegid, geteuid, getgid, getuid};
    let errno = crate::platform::ERRNO.get();
    let secure = crate::header::sys_auxv::getauxval(crate::header::elf::AT_SECURE as _) != 0
        || getuid() != geteuid()
        || getgid() != getegid();
    crate::platform::ERRNO.set(errno);
    secure
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/getenv.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getenv(name: *const c_char) -> *mut c_char {
    unsafe { find_env(name) }
        .map(|val| val.1)
        .unwrap_or(ptr::null_mut())
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/getsubopt.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getsubopt(
    optionp: *mut *mut c_char,
    keylistp: *const *mut c_char,
    valuep: *mut *mut c_char,
) -> c_int {
    if optionp.is_null()
        || (unsafe { *optionp }).is_null()
        || keylistp.is_null()
        || valuep.is_null()
    {
        return -1;
    }

    let start = unsafe { *optionp };
    let mut cursor = start;
    let mut found_comma = false;

    while unsafe { *cursor } != 0 {
        if unsafe { *cursor } == ByteLiteral::cast_cchar(b',') {
            unsafe { *cursor = 0 };
            unsafe { *optionp = cursor.add(1) };
            found_comma = true;
            break;
        }
        cursor = unsafe { cursor.add(1) };
    }

    if !found_comma {
        unsafe { *optionp = cursor };
    }

    let mut i = 0;
    while !(unsafe { *keylistp.add(i) }).is_null() {
        let token = unsafe { *keylistp.add(i) };
        let token_len = unsafe { strlen(token) };

        if unsafe { strncmp(start, token, token_len) } == 0 {
            let suffix_char = unsafe { *start.add(token_len) };

            if suffix_char == ByteLiteral::cast_cchar(b'=') {
                unsafe { *valuep = start.add(token_len + 1) };
                return c_int::try_from(i)
                    .expect("always positive; extremely unlikely to exceed c_int::MAX");
            } else if suffix_char == 0 {
                unsafe { *valuep = ptr::null_mut() };
                return c_int::try_from(i)
                    .expect("always positive; extremely unlikely to exceed c_int::MAX");
            }
        }
        i += 1;
    }

    unsafe { *valuep = start };
    -1
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/grantpt.html>.
///
/// Grants access to the subterm pseudo-terminal device.
///
/// # Implementation
/// stafeto validates the master descriptor and assigns the slave's ownership.
#[unsafe(no_mangle)]
pub extern "C" fn grantpt(fildes: c_int) -> c_int {
    #[cfg(stafeto)]
    {
        Sys::grantpt(fildes).or_minus_one_errno()
    }
    #[cfg(not(stafeto))]
    {
        let _ = fildes;
        0
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/initstate.html>.
// Ported from musl
#[unsafe(no_mangle)]
pub unsafe extern "C" fn initstate(seed: c_uint, state: *mut c_char, size: size_t) -> *mut c_char {
    if size < 8 {
        ptr::null_mut()
    } else {
        let mut random_state = random::state_lock();
        let old_state = unsafe { random_state.save() };
        random_state.n = match size {
            0..=7 => unreachable!(), // ensured above
            8..=31 => 0,
            32..=63 => 7,
            64..=127 => 15,
            128..=255 => 31,
            _ => 63,
        };

        random_state.x_ptr = unsafe { (state.cast::<[u8; 4]>()).add(1) };
        unsafe { random_state.seed(seed) };
        unsafe { random_state.save() };

        old_state.cast::<_>()
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/drand48.html>.
///
/// # Safety
/// The caller must ensure that `xsubi` is convertible to a
/// `&mut [c_ushort; 3]`.
///
/// # Panics
/// Panics if the function is unable to obtain a lock on the generator's global
/// state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn jrand48(xsubi: *mut c_ushort) -> c_long {
    let params = rand48::params();
    let xsubi_mut: &mut [c_ushort; 3] = unsafe { slice::from_raw_parts_mut(xsubi, 3) }
        .try_into()
        .unwrap();
    let new_xsubi_value = params.step(xsubi_mut.into());
    *xsubi_mut = new_xsubi_value.into();
    new_xsubi_value.get_i32()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/a64l.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn l64a(value: c_long) -> *mut c_char {
    // POSIX says we should only consider the lower 32 bits of value.
    #[cfg(not(target_arch = "x86"))]
    #[expect(clippy::cast_possible_truncation, reason = "desired behaviour")]
    let value_as_i32 = value as i32;
    #[cfg(target_arch = "x86")]
    let value_as_i32 = value;

    /* If we pretend to extend the 32-bit value with 4 binary zeros, we
     * would get a 36-bit integer. The number of base-64 digits to be
     * left unused can then be found by taking the number of leading
     * zeros, dividing by 6 and rounding down (i.e. using integer
     * division). */
    let num_output_digits = usize::try_from(6 - (value_as_i32.leading_zeros() + 4) / 6).unwrap();

    // Reset buffer (and have null terminator in place for any result)
    unsafe { L64A_BUFFER.unsafe_set([0; 7]) };

    for i in 0..num_output_digits {
        // Conversion to c_char always succeeds for the range 0..=63
        let digit_value = c_char::try_from((value_as_i32 >> (6 * i)) & 63).unwrap();

        (unsafe { L64A_BUFFER.unsafe_mut() })[i] = match digit_value {
            0..=11 => {
                // ./0123456789 for values 0 to 11. b'.' == 46
                46 + digit_value
            }
            12..=37 => {
                // A-Z for values 12 to 37. b'A' == 65, 65-12 == 53
                53 + digit_value
            }
            38..=63 => {
                // a-z for values 38 to 63. b'a' == 97, 97-38 == 59
                59 + digit_value
            }
            _ => unreachable!(), // Guaranteed by taking "& 63" above
        };
    }

    unsafe { L64A_BUFFER.unsafe_mut().as_mut_ptr() }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/labs.html>.
#[unsafe(no_mangle)]
pub extern "C" fn labs(i: c_long) -> c_long {
    i.abs()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/drand48.html>.
///
/// # Safety
/// The caller must ensure that `param` is convertible to a
/// `&mut [c_ushort; 7]`.
///
/// # Panics
/// Panics if the function is unable to obtain a lock on the generator's global
/// state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn lcong48(param: *mut c_ushort) {
    let mut xsubi = rand48::xsubi_lock();
    let mut params = rand48::params_mut();

    let param_slice = unsafe { slice::from_raw_parts(param, 7) };

    let xsubi_ref: &[c_ushort; 3] = param_slice[0..3].try_into().unwrap();
    let a_ref: &[c_ushort; 3] = param_slice[3..6].try_into().unwrap();
    let c = param_slice[6];

    *xsubi = xsubi_ref.into();
    params.set(a_ref, c);
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ldiv.html>.
#[repr(C)]
pub struct ldiv_t {
    quot: c_long,
    rem: c_long,
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ldiv.html>.
#[unsafe(no_mangle)]
pub extern "C" fn ldiv(numer: c_long, denom: c_long) -> ldiv_t {
    ldiv_t {
        quot: numer / denom,
        rem: numer % denom,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/labs.html>.
#[unsafe(no_mangle)]
pub extern "C" fn llabs(i: c_longlong) -> c_longlong {
    i.abs()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ldiv.html>.
#[repr(C)]
pub struct lldiv_t {
    quot: c_longlong,
    rem: c_longlong,
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ldiv.html>.
#[unsafe(no_mangle)]
pub extern "C" fn lldiv(numer: c_longlong, denom: c_longlong) -> lldiv_t {
    lldiv_t {
        quot: numer / denom,
        rem: numer % denom,
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/drand48.html>.
///
/// # Panics
/// Panics if the function is unable to obtain a lock on the generator's global
/// state.
#[unsafe(no_mangle)]
pub extern "C" fn lrand48() -> c_long {
    let params = rand48::params();
    let mut xsubi = rand48::xsubi_lock();
    *xsubi = params.step(*xsubi);
    xsubi.get_u31()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/malloc.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(size: size_t) -> *mut c_void {
    let ptr = unsafe { platform::alloc(size) };
    if ptr.is_null() {
        platform::ERRNO.set(ENOMEM);
    }
    ptr
}

/// Non-POSIX, see <https://www.man7.org/linux/man-pages/man3/posix_memalign.3.html>.
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn memalign(alignment: size_t, size: size_t) -> *mut c_void {
    if alignment.is_power_of_two() {
        let ptr = unsafe { platform::alloc_align(size, alignment) };
        if ptr.is_null() {
            platform::ERRNO.set(ENOMEM);
        }
        ptr
    } else {
        platform::ERRNO.set(EINVAL);
        ptr::null_mut()
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mblen.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mblen(s: *const c_char, n: size_t) -> c_int {
    let mut wc: wchar_t = 0;
    let mut state: mbstate_t = mbstate_t::new();
    let result: usize = unsafe { mbrtowc(&raw mut wc, s, n, &raw mut state) };

    if result == (-1isize).cast_unsigned() {
        return -1;
    }
    if result == (-2isize).cast_unsigned() {
        return -1;
    }

    c_int::try_from(result).expect("only possible return value at this point should be 0")
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mbstowcs.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbstowcs(pwcs: *mut wchar_t, mut s: *const c_char, n: size_t) -> size_t {
    let mut state: mbstate_t = mbstate_t::new();
    unsafe { mbsrtowcs(pwcs, &raw mut s, n, &raw mut state) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mbtowc.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbtowc(pwc: *mut wchar_t, s: *const c_char, n: size_t) -> c_int {
    let mut state: mbstate_t = mbstate_t::new();
    // An incomplete character is -1 here (mbtowc keeps no state).
    match unsafe { mbrtowc(pwc, s, n, &raw mut state) } {
        r if r == (-2isize).cast_unsigned() => -1,
        r => r as c_int,
    }
}

/// What one try of a temporary name came to.
enum Tried<T> {
    Made(T),
    /// The name exists: the next name is tried.
    Taken,
    /// Any other error: the search ends with the errno the try left.
    Failed,
}

fn inner_mktemp<T, F>(name: *mut c_char, suffix_len: c_int, mut attempt: F) -> Option<T>
where
    F: FnMut() -> Tried<T>,
{
    let len = unsafe { c_int::try_from(strlen(name)).expect("name unlikely to exceed c_int::MAX") };

    if len < 6 || suffix_len > len - 6 {
        platform::ERRNO.set(errno::EINVAL);
        return None;
    }

    for i in (len - suffix_len - 6)..(len - suffix_len) {
        if unsafe { *name.offset(i as isize) } != ByteLiteral::cast_cchar(b'X') {
            platform::ERRNO.set(errno::EINVAL);
            return None;
        }
    }

    // The names come from the system's generator and from nothing else: a
    // process without one fails with ENOSYS and leaves the template alone. A
    // name from the clock would be one that another process can guess.
    for _ in 0..100 {
        let mut chars = [0u8; 6];
        if !random_alphanumerics(&mut chars) {
            platform::ERRNO.set(errno::ENOSYS);
            return None;
        }
        unsafe {
            for (i, c) in chars.iter().enumerate() {
                *name.offset((len as isize) - (suffix_len as isize) - (i as isize) - 1) =
                    *c as c_char
            }
        }

        match attempt() {
            Tried::Made(result) => return Some(result),
            Tried::Taken => {}
            Tried::Failed => return None,
        }
    }

    platform::ERRNO.set(errno::EEXIST);

    None
}

/// Fills `out` with letters and digits drawn from `getrandom`, each of the
/// 62 equally likely (bytes from 248 up are dropped, 248 being a multiple
/// of 62); false when the platform has no generator. A wait for the first
/// seed that a signal handler ended goes on.
fn random_alphanumerics(out: &mut [u8]) -> bool {
    const SET: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut filled = 0;
    while filled < out.len() {
        let mut bytes = [0u8; 16];
        if crate::header::sys_random::fill(&mut bytes).is_err() {
            return false;
        }
        for b in bytes {
            if b < 248 && filled < out.len() {
                out[filled] = SET[usize::from(b) % 62];
                filled += 1;
            }
        }
    }
    true
}

/// The 8 bytes of AT_RANDOM that the canary does not use (0 when there are
/// none, or after the first call of arc4random has taken them). The first
/// arc4random output starts from them, so a process that never needs more
/// asks the entropy service for nothing.
static ARC4_FIRST: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Keeps the spare bytes of AT_RANDOM for the first arc4random call.
pub(crate) fn set_arc4random_first(value: u64) {
    ARC4_FIRST.store(value, core::sync::atomic::Ordering::Relaxed);
}

/// Bytes of the system's generator. A process that has none cannot go on
/// in safety, so the call ends it, as on OpenBSD.
fn arc4random_fill(out: &mut [u8]) {
    let first = ARC4_FIRST.swap(0, core::sync::atomic::Ordering::Relaxed);
    let mut out = out;
    if first != 0 {
        let n = out.len().min(8);
        let (head, rest) = out.split_at_mut(n);
        head.copy_from_slice(&first.to_ne_bytes()[..n]);
        out = rest;
    }
    // A short read and a wait for the first seed that a signal handler
    // ended go on, as getentropy's do: arc4random has no way to fail.
    if crate::header::sys_random::fill(out).is_err() {
        unsafe { abort() };
    }
}

/// See <https://man.openbsd.org/arc4random.3>.
#[unsafe(no_mangle)]
pub extern "C" fn arc4random() -> u32 {
    let mut bytes = [0u8; 4];
    arc4random_fill(&mut bytes);
    u32::from_ne_bytes(bytes)
}

/// See <https://man.openbsd.org/arc4random.3>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn arc4random_buf(buf: *mut c_void, nbytes: size_t) {
    if nbytes != 0 {
        arc4random_fill(unsafe { slice::from_raw_parts_mut(buf.cast::<u8>(), nbytes) });
    }
}

/// See <https://man.openbsd.org/arc4random.3>.
///
/// A number below `upper_bound`, each equally likely: the words below
/// 2^32 mod `upper_bound` are dropped.
#[unsafe(no_mangle)]
pub extern "C" fn arc4random_uniform(upper_bound: u32) -> u32 {
    if upper_bound < 2 {
        return 0;
    }
    let min = upper_bound.wrapping_neg() % upper_bound;
    loop {
        let r = arc4random();
        if r >= min {
            return r % upper_bound;
        }
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mkdtemp.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mkdtemp(name: *mut c_char) -> *mut c_char {
    inner_mktemp(name, 0, || {
        let name_c = unsafe { CStr::from_ptr(name) };
        match Sys::mkdir(name_c, 0o700) {
            Ok(()) => Tried::Made(name),
            Err(Errno(code)) if code == errno::EEXIST => Tried::Taken,
            Err(Errno(code)) => {
                platform::ERRNO.set(code);
                Tried::Failed
            }
        }
    })
    .unwrap_or(ptr::null_mut())
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mkdtemp.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mkostemp(name: *mut c_char, flags: c_int) -> c_int {
    unsafe { mkostemps(name, 0, flags) }
}

/// Non-POSIX, see <https://www.man7.org/linux/man-pages/man3/mkstemp.3.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mkostemps(
    name: *mut c_char,
    suffix_len: c_int,
    mut flags: c_int,
) -> c_int {
    // TODO: Rustify impl

    flags &= !O_ACCMODE;
    flags |= O_RDWR | O_CREAT | O_EXCL;

    inner_mktemp(name, suffix_len, || {
        let name = unsafe { CStr::from_ptr(name) };
        let fd = Sys::open(name, flags, 0o600).or_minus_one_errno();

        if fd >= 0 {
            Tried::Made(fd)
        } else if platform::ERRNO.get() == errno::EEXIST {
            Tried::Taken
        } else {
            Tried::Failed
        }
    })
    .unwrap_or(-1)
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/mkdtemp.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mkstemp(name: *mut c_char) -> c_int {
    unsafe { mkostemps(name, 0, 0) }
}

/// Non-POSIX, see <https://www.man7.org/linux/man-pages/man3/mkstemp.3.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mkstemps(name: *mut c_char, suffix_len: c_int) -> c_int {
    unsafe { mkostemps(name, suffix_len, 0) }
}

/// See <https://pubs.opengroup.org/onlinepubs/009695399/functions/mktemp.html>.
///
/// # Deprecation
/// The `mktemp()` function was marked as legacy in the Open Group Base
/// Specifications Issue 6, and the function was removed in Issue 7.
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mktemp(name: *mut c_char) -> *mut c_char {
    if inner_mktemp(name, 0, || {
        let name = unsafe { CStr::from_ptr(name) };
        if Sys::access(name, 0) == Err(Errno(ENOENT)) {
            Tried::Made(())
        } else {
            Tried::Taken
        }
    })
    .is_none()
    {
        unsafe { *name = 0 };
    }
    name
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/drand48.html>.
///
/// # Panics
/// Panics if the function is unable to obtain a lock on the generator's global
/// state.
#[unsafe(no_mangle)]
pub extern "C" fn mrand48() -> c_long {
    let params = rand48::params();
    let mut xsubi = rand48::xsubi_lock();
    *xsubi = params.step(*xsubi);
    xsubi.get_i32()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/drand48.html>.
///
/// # Safety
/// The caller must ensure that `xsubi` is convertible to a
/// `&mut [c_ushort; 3]`.
///
/// # Panics
/// Panics if the function is unable to obtain a lock on the generator's global
/// state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nrand48(xsubi: *mut c_ushort) -> c_long {
    let params = rand48::params();
    let xsubi_mut: &mut [c_ushort; 3] = unsafe { slice::from_raw_parts_mut(xsubi, 3) }
        .try_into()
        .unwrap();
    let new_xsubi_value = params.step(xsubi_mut.into());
    *xsubi_mut = new_xsubi_value.into();
    new_xsubi_value.get_u31()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/posix_memalign.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_memalign(
    memptr: *mut *mut c_void,
    alignment: size_t,
    size: size_t,
) -> c_int {
    const VOID_PTR_SIZE: usize = mem::size_of::<*mut c_void>();

    if alignment.is_multiple_of(VOID_PTR_SIZE) && alignment.is_power_of_two() {
        let ptr = unsafe { platform::alloc_align(size, alignment) };
        unsafe { *memptr = ptr };
        if ptr.is_null() { ENOMEM } else { 0 }
    } else {
        unsafe { *memptr = ptr::null_mut() };
        EINVAL
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/posix_openpt.html>.
///
/// Establishes a connection between a manager device for a pseudo-terminal and
/// a file descriptor.
///
/// Upon success, opens a file desciptor for a manager pseudo-terminal device
/// and returns a non-negative integer representing a file descriptor. Upon
/// failure, returns `-1` and sets errno to indicate the error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_openpt(flags: c_int) -> c_int {
    #[cfg(target_os = "redox")]
    let r = unsafe { open(c"/scheme/pty/ptmx".as_ptr(), flags) };
    #[cfg(target_os = "linux")]
    let r = unsafe { open(c"/dev/ptmx".as_ptr(), flags) };

    if r < 0 && platform::ERRNO.get() == ENOSPC {
        platform::ERRNO.set(EAGAIN);
    }

    r
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ptsname.html>.
///
/// Returns the name of the subsidiary pseudo-terminal device associated with a
/// manager pseudo-terminal device.
///
/// Upon success, returns a pointer to a string which is the name of the
/// subsidiary pseudo-terminal device. Upon failure, returns a null pointer and
/// sets errno to indicate the error value.
///
/// # Safety
/// - The application shall not modify the string returned.
/// - The returned pointer might be invalidated or the string content might be
///   overwritten by a subsequent call to `ptsname()`.
/// - The returned pointer and string content might be invalidated if the
///   calling thread is terminated.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ptsname(fildes: c_int) -> *mut c_char {
    const PTS_BUFFER_LEN: usize = limits::TTY_NAME_MAX as usize;
    static mut PTS_BUFFER: [c_char; PTS_BUFFER_LEN] = [0; PTS_BUFFER_LEN];
    let ret = unsafe { ptsname_r(fildes, (&raw mut PTS_BUFFER).cast(), PTS_BUFFER_LEN) };
    if ret != 0 {
        platform::ERRNO.set(ret);
        ptr::null_mut()
    } else {
        (&raw mut PTS_BUFFER).cast()
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/ptsname.html>.
///
/// Stores the name of the subsidiary pseudo-terminal device corresponding to
/// `fildes` in the character array referenced by `name`. The array is
/// `namesize` characters long and should have space for the `name` and the
/// terminating null character.
///
/// Upon success, returns `0`. Upon failure, an error number is returned to
/// indicate the error.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ptsname_r(fildes: c_int, name: *mut c_char, namesize: size_t) -> c_int {
    if name.is_null() {
        EINVAL
    } else {
        let mut pty: c_int = 0;

        if unsafe { ioctl(fildes, TIOCGPTN, ptr::from_mut(&mut pty).cast::<c_void>()) } == 0 {
            // Linux and Redox use different resource names for PTS's.
            #[cfg(target_os = "linux")]
            let inner_name = format!("/dev/pts/{}", pty);
            #[cfg(target_os = "redox")]
            let inner_name = format!("/scheme/pty/{}", pty);
            let len = inner_name.len();
            // We need + 1 to account for the NUL terminator.
            if len + 1 > namesize {
                ERANGE
            } else {
                // we have checked the string will fit in the buffer
                // so can use strcpy safely
                let s = inner_name.as_ptr().cast();
                unsafe { ptr::copy_nonoverlapping(s, name, len) };
                // NUL-terminate the result.
                unsafe { *(name.add(len)) = 0 };
                0
            }
        } else {
            let errno = platform::ERRNO.get();
            log::warn!("ptsname_r ioctl failure: {errno}");
            errno
        }
    }
}

unsafe fn put_new_env(insert: *mut c_char) {
    // XXX: Another problem is that `environ` can be set to any pointer, which means there is a
    // chance of a memory leak. But we can check if it was the same as before, like musl does.
    if unsafe { platform::environ } == unsafe { platform::OUR_ENVIRON.unsafe_mut().as_mut_ptr() } {
        {
            // The list ends at its first null, which is not always the last
            // element: the idiom of clearenv (`environ[0] = NULL`) ends it
            // early and leaves the old elements behind.
            let used = platform::environ_iter().count();
            let our_environ = unsafe { &mut *platform::OUR_ENVIRON.as_mut_ptr() };
            our_environ.truncate(used);
            our_environ.push(insert);
            our_environ.push(core::ptr::null_mut());
        }
        // Likely a no-op but is needed due to Stacked Borrows.
        unsafe { platform::environ = platform::OUR_ENVIRON.unsafe_mut().as_mut_ptr() };
    } else {
        {
            let our_environ = unsafe { &mut *platform::OUR_ENVIRON.as_mut_ptr() };
            our_environ.clear();
            our_environ.extend(platform::environ_iter());
            our_environ.push(insert);
            our_environ.push(core::ptr::null_mut());
        }
        unsafe { platform::environ = platform::OUR_ENVIRON.unsafe_mut().as_mut_ptr() };
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/putenv.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn putenv(insert: *mut c_char) -> c_int {
    assert_ne!(insert, ptr::null_mut(), "putenv(NULL)");
    if let Some((i, _)) = unsafe { find_env(insert) } {
        // XXX: The POSIX manual states that environment variables can be *set* via the `environ`
        // global variable. While we can check if a pointer belongs to our allocator, or check
        // `environ` against a vector which we control, it is likely not worth the effort.
        unsafe { platform::environ.add(i).write(insert) };
    } else {
        unsafe { put_new_env(insert) };
    }
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/qsort.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn qsort(
    base: *mut c_void,
    nel: size_t,
    width: size_t,
    compar: Option<extern "C" fn(*const c_void, *const c_void) -> c_int>,
) {
    if let Some(comp) = compar {
        // XXX: check width too?  not specified
        if nel > 0 {
            // XXX: maybe try to do mergesort/timsort first and fallback to introsort if memory
            //      allocation fails?  not sure what is ideal
            let mut ctx = QsortContext { comp };
            unsafe { sort::introsort(base.cast::<c_char>(), nel, width, &mut ctx) };
        }
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/qsort_r.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn qsort_r(
    base: *mut c_void,
    nel: size_t,
    width: size_t,
    compar: Option<extern "C" fn(*const c_void, *const c_void, *mut c_void) -> c_int>,
    arg: *mut c_void,
) {
    if let (Some(comp), true) = (compar, nel > 0) {
        let mut ctx = QsortRContext { comp, arg };
        unsafe { sort::introsort(base.cast::<c_char>(), nel, width, &mut ctx) };
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/quick_exit.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn quick_exit(status: c_int) -> ! {
    for i in (0..unsafe { AT_QUICK_EXIT_FUNCS.unsafe_ref() }.len()).rev() {
        if let Some(func) = unsafe { AT_QUICK_EXIT_FUNCS.unsafe_ref() }[i] {
            (func)();
        }
    }

    Sys::exit(status);
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/rand.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rand() -> c_int {
    unsafe {
        match RNG {
            Some(ref mut rng) => rng_sampler().sample(rng),
            None => {
                // Before any srand the sequence is that of srand(1).
                let mut rng = seeded_rng(1);
                let ret = rng_sampler().sample(&mut rng);
                RNG = Some(rng);
                ret
            }
        }
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9699919799/functions/rand.html>.
///
/// # Deprecation
/// The `rand_r()` function was marked as obsolescent in the Open Group Base
/// Specifications Issue 7, and the function was removed in Issue 8.
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn rand_r(seed: *mut c_uint) -> c_int {
    if seed.is_null() {
        errno::EINVAL
    } else {
        // set the type explicitly so this will fail if the array size for XorShiftRng changes
        let seed_arr: [u8; 16] = unsafe { mem::transmute([*seed; 16 / mem::size_of::<c_uint>()]) };

        let mut rng = XorShiftRng::from_seed(seed_arr);
        let ret = rng_sampler().sample(&mut rng);

        unsafe { *seed = ret as _ };

        ret
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/initstate.html>.
// Ported from musl
#[unsafe(no_mangle)]
pub unsafe extern "C" fn random() -> c_long {
    let mut random_state = random::state_lock();

    let k: u32;

    unsafe { random_state.ensure_x_ptr_init() };

    if random_state.n == 0 {
        let x_old = u32::from_ne_bytes(unsafe { *random_state.x_ptr });
        let x_new = random::lcg31_step(x_old);
        unsafe { *random_state.x_ptr = x_new.to_ne_bytes() };
        k = x_new;
    } else {
        // The non-u32-aligned way of saying x[i] += x[j]...
        let x_i_old =
            u32::from_ne_bytes(unsafe { *random_state.x_ptr.add(usize::from(random_state.i)) });
        let x_j =
            u32::from_ne_bytes(unsafe { *random_state.x_ptr.add(usize::from(random_state.j)) });
        let x_i_new = x_i_old.wrapping_add(x_j);
        unsafe { *random_state.x_ptr.add(usize::from(random_state.i)) = x_i_new.to_ne_bytes() };

        k = x_i_new >> 1;

        random_state.i += 1;
        if random_state.i == random_state.n {
            random_state.i = 0;
        }

        random_state.j += 1;
        if random_state.j == random_state.n {
            random_state.j = 0;
        }
    }

    /* Both branches of this function result in a "u31", which will
     * always fit in a c_long. */
    #[cfg(not(target_arch = "x86"))]
    return c_long::from(k);
    #[cfg(target_arch = "x86")] // c_long on x86 is i32 so not infallible cast
    c_long::try_from(k).unwrap()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/realloc.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(ptr: *mut c_void, size: size_t) -> *mut c_void {
    let new_ptr = unsafe { platform::realloc(ptr, size) };
    if new_ptr.is_null() {
        platform::ERRNO.set(ENOMEM);
    }
    new_ptr
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/realloc.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn reallocarray(ptr: *mut c_void, m: size_t, n: size_t) -> *mut c_void {
    //Handle possible integer overflow in size calculation
    match m.checked_mul(n) {
        Some(size) => unsafe { realloc(ptr, size) },
        None => {
            // For overflowing multiplication, we have to set errno here
            platform::ERRNO.set(ENOMEM);
            ptr::null_mut()
        }
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/realpath.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn realpath(pathname: *const c_char, resolved: *mut c_char) -> *mut c_char {
    if pathname.is_null() {
        platform::ERRNO.set(EINVAL);
        return ptr::null_mut();
    }
    let allocated = resolved.is_null();
    let ptr = if allocated {
        (unsafe { malloc(limits::PATH_MAX) }).cast::<c_char>()
    } else {
        resolved
    };
    if ptr.is_null() {
        return ptr::null_mut();
    }

    let out = unsafe { slice::from_raw_parts_mut(ptr.cast::<u8>(), limits::PATH_MAX) };
    match Sys::realpath(unsafe { CStr::from_ptr(pathname) }, out) {
        Ok(()) => ptr,
        Err(error) => {
            // The buffer the call allocated goes with the failure.
            if allocated {
                unsafe { free(ptr.cast()) };
            }
            platform::ERRNO.set(error.0);
            ptr::null_mut()
        }
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/drand48.html>.
///
/// # Safety
/// The caller must ensure that `seed16v` is convertible to a `&[c_ushort; 3]`.
/// Additionally, the caller must ensure that the function has exclusive access
/// to the static buffer it returns; this includes avoiding simultaneous calls
/// to this function.
///
/// # Panics
/// Panics if the function is unable to obtain a lock on the generator's global
/// state.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn seed48(seed16v: *mut c_ushort) -> *mut c_ushort {
    static RETURN_BUFFER: RawCell<[c_ushort; 3]> = RawCell::new([0; 3]);

    let mut params = rand48::params_mut();
    let mut xsubi = rand48::xsubi_lock();

    // SAFETY: the caller is required to ensure seed16v is convertible to
    // &[c_ushort; 3].
    let seed16v_ref: &[c_ushort; 3] = unsafe { slice::from_raw_parts(seed16v, 3) }
        .try_into()
        .unwrap();

    // SAFETY: the caller is required to ensure exclusive access to
    // RETURN_BUFFER.
    let return_buffer_mut = unsafe { RETURN_BUFFER.unsafe_mut() };
    *return_buffer_mut = (*xsubi).into();
    *xsubi = seed16v_ref.into();
    params.reset();
    RETURN_BUFFER.as_mut_ptr().cast()
}

unsafe fn copy_kv(
    existing: *mut c_char,
    key: *const c_char,
    value: *const c_char,
    key_len: usize,
    value_len: usize,
) {
    unsafe { core::ptr::copy_nonoverlapping(key, existing, key_len) };
    unsafe { core::ptr::write(existing.add(key_len), ByteLiteral::cast_cchar(b'=')) };
    unsafe { core::ptr::copy_nonoverlapping(value, existing.add(key_len + 1), value_len) };
    unsafe { core::ptr::write(existing.add(key_len + 1 + value_len), 0) };
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/setenv.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setenv(
    key: *const c_char,
    value: *const c_char,
    overwrite: c_int,
) -> c_int {
    let key_len = unsafe { strlen(key) };
    let value_len = unsafe { strlen(value) };

    if let Some((i, existing)) = unsafe { find_env(key) } {
        if overwrite == 0 {
            return 0;
        }

        let existing_len = unsafe { strlen(existing) };

        if existing_len >= value_len {
            // Reuse existing element's allocation
            unsafe { core::ptr::copy_nonoverlapping(value, existing, value_len) };
            //TODO: fill to end with zeroes
            unsafe { core::ptr::write(existing.add(value_len), 0) };
        } else {
            // Reuse platform::environ slot, but allocate a new pointer.
            let ptr = unsafe { platform::alloc(key_len as usize + 1 + value_len as usize + 1) }
                .cast::<c_char>();
            unsafe { copy_kv(ptr, key, value, key_len, value_len) };
            unsafe { platform::environ.add(i).write(ptr) };
        }
    } else {
        // Expand platform::environ and allocate a new pointer.
        let ptr = unsafe { platform::alloc(key_len as usize + 1 + value_len as usize + 1) }
            .cast::<c_char>();
        unsafe { copy_kv(ptr, key, value, key_len, value_len) };
        unsafe { put_new_env(ptr) };
    }

    //platform::free(platform::inner_environ[index] as *mut c_void);

    0
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/initstate.html>.
// Ported from musl. The state parameter is no longer const in newer versions of POSIX.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setstate(state: *mut c_char) -> *mut c_char {
    let mut random_state = random::state_lock();

    let old_state = unsafe { random_state.save() };
    unsafe { random_state.load(state.cast::<_>()) };

    old_state.cast::<_>()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/rand.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn srand(seed: c_uint) {
    unsafe { RNG = Some(seeded_rng(seed)) };
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/drand48.html>.
///
/// # Panics
/// Panics if the function is unable to obtain a lock on the generator's global
/// state.
#[unsafe(no_mangle)]
pub extern "C" fn srand48(seedval: c_long) {
    let mut params = rand48::params_mut();
    let mut xsubi = rand48::xsubi_lock();

    params.reset();
    /* Set the high 32 bits of the 48-bit X_i value to the lower 32 bits
     * of the input argument, and the lower 16 bits to 0x330e, as
     * specified in POSIX. */
    *xsubi = ((u64::from(seedval as u32) << 16) | 0x330e)
        .try_into()
        .unwrap();
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/initstate.html>.
// Ported from musl
#[unsafe(no_mangle)]
pub unsafe extern "C" fn srandom(seed: c_uint) {
    let mut random_state = random::state_lock();

    unsafe { random_state.seed(seed) };
}

pub fn parse_sign(orig: CStr) -> Option<(bool, CStr)> {
    let (first, advanced) = orig.split_first()?;
    Some(match first {
        b'+' => (true, advanced),
        b'-' => (false, advanced),
        _ => (true, orig),
    })
}

pub fn detect_base(s: CStr) -> Option<(c_int, CStr)> {
    let (first, adv1) = s.split_first()?;

    Some(match (first, adv1.split_first()) {
        (b'0', Some((b'x' | b'X', adv2)))
            if adv2
                .split_first()
                .is_some_and(|(digit, _)| digit.is_ascii_hexdigit()) =>
        {
            (16, adv2)
        }
        // The leading zero is itself an octal digit, including before an
        // invalid digit or a hexadecimal prefix without any hexadecimal digit.
        (b'0', _) => (8, s),
        (_, _) => (10, s),
    })
}

/// In base 8 the prefix `0` is optional, so a leading zero is an ordinary
/// digit: "600" and "0600" both give 384, and "0x" gives 0 with the end
/// pointer after the zero.
pub fn convert_octal(s: CStr) -> Option<(c_ulong, CStr, bool)> {
    convert_integer(s, 8)
}

pub fn convert_hex(s: CStr) -> Option<(c_ulong, CStr, bool)> {
    let (first, next) = s.split_first()?;

    // The prefix 0x counts only before a hexadecimal digit: "0x" alone is the
    // number 0 and ends after the zero.
    if first == b'0'
        && let Some((b'x' | b'X', next)) = next.split_first()
        && next
            .split_first()
            .is_some_and(|(digit, _)| digit.is_ascii_hexdigit())
    {
        convert_integer(next, 16)
    } else {
        convert_integer(s, 16)
    }
}

pub fn convert_integer(orig_s: CStr, base: c_int) -> Option<(c_ulong, CStr, bool)> {
    // -1 means the character is invalid
    #[rustfmt::skip]
    const LOOKUP_TABLE: [c_long; 256] = [
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
         0,  1,  2,  3,  4,  5,  6,  7,  8,  9, -1, -1, -1, -1, -1, -1,
        -1, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
        25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, -1, -1, -1, -1, -1,
        -1, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24,
        25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
        -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1, -1,
    ];

    let mut s = orig_s;
    let mut num: c_ulong = 0;
    let mut overflowed = false;

    while let Some((c, next_s)) = s.split_first() {
        // `-1 as usize` is usize::MAX
        // `-1 as u8 as usize` is u8::MAX
        // It extends by the sign bit unless we cast it to unsigned first.
        let val = LOOKUP_TABLE[usize::from(c)];
        if val == -1 || val as c_int >= base {
            break;
        } else {
            if let Some(res) = num
                .checked_mul(base as c_ulong)
                .and_then(|num| num.checked_add(val as c_ulong))
            {
                num = res;
            } else {
                platform::ERRNO.set(ERANGE);
                num = c_ulong::MAX;
                overflowed = true;
            }

            s = next_s;
        }
    }

    if s.as_ptr() != orig_s.as_ptr() {
        Some((num, s, overflowed))
    } else {
        None
    }
}

unsafe extern "C" {
    // The scanner of floating-point text, src/c/floatscan.c.
    fn relibc_strtod(s: *const c_char, endptr: *mut *mut c_char) -> c_double;
    fn relibc_strtof(s: *const c_char, endptr: *mut *mut c_char) -> c_float;
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/strtod.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtod(s: *const c_char, endptr: *mut *mut c_char) -> c_double {
    unsafe { relibc_strtod(s, endptr) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/strtod.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtof(s: *const c_char, endptr: *mut *mut c_char) -> c_float {
    unsafe { relibc_strtof(s, endptr) }
}

/// Non-POSIX (glibc, musl and the BSDs have it; libc++ calls it), see
/// <https://www.man7.org/linux/man-pages/man3/strtod_l.3.html>.
///
/// The conversion of `strtod` does not depend on the locale (the decimal point
/// is always `.`), so the locale argument is not read.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtod_l(
    s: *const c_char,
    endptr: *mut *mut c_char,
    _loc: super::bits_locale_t::locale_t,
) -> c_double {
    unsafe { strtod(s, endptr) }
}

/// Non-POSIX, see `strtod_l`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtof_l(
    s: *const c_char,
    endptr: *mut *mut c_char,
    _loc: super::bits_locale_t::locale_t,
) -> c_float {
    unsafe { strtof(s, endptr) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/strtol.html>.
///
/// Converts the initial portion of the string pointed to by `nptr` to a type
/// `long`.
///
/// Upon success, returns the converted value. If no conversion could be
/// performed or the value of `base` is not supported, returns `0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtol(
    nptr: *const c_char,
    endptr: *mut *mut c_char,
    base: c_int,
) -> c_long {
    strto_impl!(
        c_long,
        true,
        c_long::MAX,
        c_long::MIN,
        unsafe { CStr::from_ptr(nptr) },
        unsafe { endptr.as_mut() },
        base
    )
}

// TODO: strtold(), when long double is available

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/strtol.html>.
///
/// Converts the initial portion of the string pointed to by `nptr` to a type
/// `long long`.
///
/// Upon success, returns the converted value. If no conversion could be
/// performed or the value of `base` is not supported, returns `0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoll(
    nptr: *const c_char,
    endptr: *mut *mut c_char,
    base: c_int,
) -> c_longlong {
    strto_impl!(
        c_longlong,
        true,
        c_longlong::MAX,
        c_longlong::MIN,
        unsafe { CStr::from_ptr(nptr) },
        unsafe { endptr.as_mut() },
        base
    )
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/strtoul.html>.
///
/// Converts the initial portion of the string pointed to by `str` to a type
/// `unsigned long`.
///
/// Upon success, returns the converted value. If no conversion could be
/// performed or the value of `base` is not supported, returns `0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoul(
    str: *const c_char,
    endptr: *mut *mut c_char,
    base: c_int,
) -> c_ulong {
    strto_impl!(
        c_ulong,
        false,
        c_ulong::MAX,
        c_ulong::MIN,
        unsafe { CStr::from_ptr(str) },
        unsafe { endptr.as_mut() },
        base
    )
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/strtoul.html>.
///
/// Converts the initial portion of the string pointed to by `str` to a type
/// `unsigned long long`.
///
/// Upon success, returns the converted value. If no conversion could be
/// performed or the value of `base` is not supported, returns `0`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn strtoull(
    str: *const c_char,
    endptr: *mut *mut c_char,
    base: c_int,
) -> c_ulonglong {
    strto_impl!(
        c_ulonglong,
        false,
        c_ulonglong::MAX,
        c_ulonglong::MIN,
        unsafe { CStr::from_ptr(str) },
        unsafe { endptr.as_mut() },
        base
    )
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/system.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn system(command: *const c_char) -> c_int {
    // TODO: rusty error handling?
    //TODO: share code with popen

    // handle shell detection on command == NULL
    if command.is_null() {
        let status = unsafe { system(c"exit 0".as_ptr().cast::<c_char>()) };
        if status == 0 {
            return 1;
        } else {
            return 0;
        }
    }

    let child_pid = unsafe { unistd::fork() };
    if child_pid == 0 {
        let command_nonnull = command.cast::<c_char>();

        let shell = c"/bin/sh".as_ptr();

        let args = [c"sh".as_ptr(), c"-c".as_ptr(), command_nonnull, ptr::null()];

        unsafe { unistd::execv(shell.cast::<c_char>(), args.as_ptr().cast::<*mut c_char>()) };

        unsafe { exit(127) };

        unreachable!();
    } else if child_pid > 0 {
        let mut wstatus = 0;
        if Sys::waitpid(child_pid, Some(Out::from_mut(&mut wstatus)), 0).or_minus_one_errno() == -1
        {
            return -1;
        }

        wstatus
    } else {
        -1
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/7908799/xsh/ttyslot.html>.
///
/// # Deprecation
/// The `ttyslot()` function was marked as obsolescent in the Open Group Base
/// Specifications Issue 5, and the function was removed in Issue 6.
#[deprecated]
// #[unsafe(no_mangle)]
pub extern "C" fn ttyslot() -> c_int {
    unimplemented!();
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/unlockpt.html>.
///
/// Unlocks the subterm pseudo-terminal device associated with the manager
/// device to which `fildes` refers.
///
/// Upon success, returns `0`. Upon failure, returns `-1` and sets errno to
/// indicate the error.
///
/// # Implementation
/// Uses `ioctl()` internally.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unlockpt(fildes: c_int) -> c_int {
    let mut u: c_int = 0;
    unsafe {
        ioctl(
            fildes,
            TIOCSPTLCK,
            ptr::from_mut::<i32>(&mut u).cast::<c_void>(),
        )
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/unsetenv.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn unsetenv(key: *const c_char) -> c_int {
    if let Some((i, _)) = unsafe { find_env(key) } {
        if unsafe { platform::environ }
            == unsafe { platform::OUR_ENVIRON.unsafe_mut().as_mut_ptr() }
        {
            // No need to worry about updating the pointer, this does not
            // reallocate in any way. And the final null is already shifted back.
            {
                let our_environ = unsafe { &mut *platform::OUR_ENVIRON.as_mut_ptr() };
                our_environ.remove(i);
            }

            // My UB paranoia.
            unsafe { platform::environ = platform::OUR_ENVIRON.unsafe_mut().as_mut_ptr() };
        } else {
            {
                let our_environ = unsafe { &mut *platform::OUR_ENVIRON.as_mut_ptr() };
                our_environ.clear();
                our_environ.extend(
                    platform::environ_iter()
                        .enumerate()
                        .filter(|&(j, _)| j != i)
                        .map(|(_, v)| v),
                );
                our_environ.push(core::ptr::null_mut());
            }
            unsafe { platform::environ = platform::OUR_ENVIRON.unsafe_mut().as_mut_ptr() };
        }
    }
    0
}

/// See <https://pubs.opengroup.org/onlinepubs/7908799/xsh/valloc.html>.
///
/// # Deprecation
/// The `valloc()` function was marked as obsolescent in the Open Group Base
/// Specifications Issue 5, and the function was removed in Issue 6.
#[deprecated]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn valloc(size: size_t) -> *mut c_void {
    /* sysconf(_SC_PAGESIZE) is a c_long and may in principle not
     * convert correctly to a size_t. */
    match size_t::try_from(unsafe { sysconf(_SC_PAGESIZE) }) {
        Ok(page_size) => {
            /* valloc() is not supposed to be able to set errno to
             * EINVAL, hence no call to memalign(). */
            let ptr = unsafe { platform::alloc_align(size, page_size) };
            if ptr.is_null() {
                platform::ERRNO.set(ENOMEM);
            }
            ptr
        }
        Err(_) => {
            // A corner case. No errno setting.
            ptr::null_mut()
        }
    }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/wcstombs.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcstombs(s: *mut c_char, mut pwcs: *const wchar_t, n: size_t) -> size_t {
    let mut state: mbstate_t = mbstate_t::new();
    unsafe { wcsrtombs(s, &raw mut pwcs, n, &raw mut state) }
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/wctomb.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wctomb(s: *mut c_char, wc: wchar_t) -> c_int {
    let mut state: mbstate_t = mbstate_t::new();
    let result: usize = unsafe { wcrtomb(s, wc, &raw mut state) };

    if result == (-1isize).cast_unsigned() {
        return -1;
    }
    if result == (-2isize).cast_unsigned() {
        return -1;
    }

    result as c_int
}

/// Non-POSIX (glibc and musl), see <https://www.man7.org/linux/man-pages/man3/clearenv.3.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clearenv() -> c_int {
    {
        let our_environ = unsafe { &mut *platform::OUR_ENVIRON.as_mut_ptr() };
        our_environ.clear();
        our_environ.push(core::ptr::null_mut());
    }
    unsafe { platform::environ = platform::OUR_ENVIRON.unsafe_mut().as_mut_ptr() };
    0
}

/// Non-POSIX (BSD, glibc and musl). The system keeps no load averages: returns -1, as when
/// the source is unreadable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getloadavg(_loadavg: *mut c_double, _nelem: c_int) -> c_int {
    -1
}
