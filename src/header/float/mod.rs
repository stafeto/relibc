//! `float.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/float.h.html>.

#[cfg(not(all(stafeto, target_arch = "aarch64")))]
use crate::header::_fenv::{FE_TONEAREST, fegetround};
use crate::platform::types::c_int;

#[cfg(all(stafeto, target_arch = "aarch64"))]
unsafe extern "C" {
    fn fegetround() -> c_int;
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/float.h.html>.
pub const FLT_RADIX: c_int = 2;

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/float.h.html>.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn flt_rounds() -> c_int {
    unsafe { __flt_rounds() }
}

/// musl's name of `flt_rounds`, which its `FLT_ROUNDS` calls.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __flt_rounds() -> c_int {
    #[cfg(all(stafeto, target_arch = "aarch64"))]
    return match unsafe { fegetround() } {
        // OpenLibm's AArch64 FE_* values map to C's FLT_ROUNDS values.
        // (the values of musl 1.2.5: the bits of the rounding mode in the FPCR)
        0 => 1,
        0x40_0000 => 2,
        0x80_0000 => 3,
        0xc0_0000 => 0,
        _ => -1,
    };
    #[cfg(not(all(stafeto, target_arch = "aarch64")))]
    match unsafe { fegetround() } {
        FE_TONEAREST => 1,
        _ => -1,
    }
}
