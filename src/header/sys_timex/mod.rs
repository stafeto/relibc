//! `sys/timex.h` implementation.
//!
//! Non-POSIX, the header of musl, see <https://man7.org/linux/man-pages/man2/adjtimex.2.html>.

use crate::{
    error::ResultExt,
    header::{sys_select::timeval, time::CLOCK_REALTIME},
    platform::types::{c_int, c_long, c_uint, clockid_t},
};

pub const ADJ_OFFSET: c_int = 0x0001;
pub const ADJ_FREQUENCY: c_int = 0x0002;
pub const ADJ_MAXERROR: c_int = 0x0004;
pub const ADJ_ESTERROR: c_int = 0x0008;
pub const ADJ_STATUS: c_int = 0x0010;
pub const ADJ_TIMECONST: c_int = 0x0020;
pub const ADJ_TAI: c_int = 0x0080;
pub const ADJ_SETOFFSET: c_int = 0x0100;
pub const ADJ_MICRO: c_int = 0x1000;
pub const ADJ_NANO: c_int = 0x2000;
pub const ADJ_TICK: c_int = 0x4000;
pub const ADJ_OFFSET_SINGLESHOT: c_int = 0x8001;
pub const ADJ_OFFSET_SS_READ: c_int = 0xa001;
pub const MOD_OFFSET: c_int = 0x0001;
pub const MOD_FREQUENCY: c_int = 0x0002;
pub const MOD_MAXERROR: c_int = 0x0004;
pub const MOD_ESTERROR: c_int = 0x0008;
pub const MOD_STATUS: c_int = 0x0010;
pub const MOD_TIMECONST: c_int = 0x0020;
pub const MOD_CLKB: c_int = 0x4000;
pub const MOD_CLKA: c_int = 0x8001;
pub const MOD_TAI: c_int = 0x0080;
pub const MOD_MICRO: c_int = 0x1000;
pub const MOD_NANO: c_int = 0x2000;
pub const STA_PLL: c_int = 0x0001;
pub const STA_PPSFREQ: c_int = 0x0002;
pub const STA_PPSTIME: c_int = 0x0004;
pub const STA_FLL: c_int = 0x0008;
pub const STA_INS: c_int = 0x0010;
pub const STA_DEL: c_int = 0x0020;
pub const STA_UNSYNC: c_int = 0x0040;
pub const STA_FREQHOLD: c_int = 0x0080;
pub const STA_PPSSIGNAL: c_int = 0x0100;
pub const STA_PPSJITTER: c_int = 0x0200;
pub const STA_PPSWANDER: c_int = 0x0400;
pub const STA_PPSERROR: c_int = 0x0800;
pub const STA_CLOCKERR: c_int = 0x1000;
pub const STA_NANO: c_int = 0x2000;
pub const STA_MODE: c_int = 0x4000;
pub const STA_CLK: c_int = 0x8000;
pub const STA_RONLY: c_int = 0xff00;
pub const TIME_OK: c_int = 0;
pub const TIME_INS: c_int = 1;
pub const TIME_DEL: c_int = 2;
pub const TIME_OOP: c_int = 3;
pub const TIME_WAIT: c_int = 4;
pub const TIME_ERROR: c_int = 5;
pub const TIME_BAD: c_int = 5;
pub const MAXTC: c_int = 6;

/// The reading of `ntp_gettime`, which no call here gives.
#[repr(C)]
pub struct ntptimeval {
    pub time: timeval,
    pub maxerror: c_long,
    pub esterror: c_long,
}

/// The discipline of the calendar, in musl's layout.
#[repr(C)]
pub struct timex {
    pub modes: c_uint,
    pub offset: c_long,
    pub freq: c_long,
    pub maxerror: c_long,
    pub esterror: c_long,
    pub status: c_int,
    pub constant: c_long,
    pub precision: c_long,
    pub tolerance: c_long,
    pub time: timeval,
    pub tick: c_long,
    pub ppsfreq: c_long,
    pub jitter: c_long,
    pub shift: c_int,
    pub stabil: c_long,
    pub jitcnt: c_long,
    pub calcnt: c_long,
    pub errcnt: c_long,
    pub stbcnt: c_long,
    pub tai: c_int,
    pub __padding: [c_int; 11],
}

/// Reads or changes the discipline of CLOCK_REALTIME; the state of the clock, or `-1` with
/// errno set.
///
/// # Safety
/// `tx` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn adjtimex(tx: *mut timex) -> c_int {
    // SAFETY: the caller's promise.
    unsafe { clock_adjtime(CLOCK_REALTIME, tx) }
}

/// `adjtimex` of the clock `clock_id`: CLOCK_REALTIME alone has a discipline.
///
/// # Safety
/// `tx` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn clock_adjtime(clock_id: clockid_t, tx: *mut timex) -> c_int {
    #[cfg(stafeto)]
    let state = {
        // SAFETY: the caller's promise.
        unsafe { crate::platform::sys::clock_adjtime(clock_id, tx) }
    };
    #[cfg(not(stafeto))]
    let state: Result<c_int, crate::error::Errno> = {
        let _ = (clock_id, tx);
        Err(crate::error::Errno(crate::header::errno::ENOSYS))
    };
    state.or_minus_one_errno()
}
