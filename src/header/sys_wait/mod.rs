//! `sys/wait.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/sys_wait.h.html>.

use crate::{
    error::ResultExt,
    header::{
        bits_timeval::timeval,
        errno::{ECHILD, EINVAL},
        signal::siginfo_t,
        sys_resource::{RUSAGE_CHILDREN, rusage},
        unistd::getpgrp,
    },
    out::Out,
    platform::{
        Pal, Sys,
        types::{c_int, id_t, pid_t},
    },
};

/// Do not hang if no status is available; return immediately.
pub const WNOHANG: c_int = 1;
/// Report status of stopped child process.
pub const WUNTRACED: c_int = 2;
/// Report status of continued child process.
pub const WCONTINUED: c_int = 8;

/// Status is returned for any child that has stopped upon receipt of a signal.
pub const WSTOPPED: c_int = 2;
/// Wait for processes that have terminated.
pub const WEXITED: c_int = 4;
/// Keep the process whose status is returned in `infop` in a waitable state.
pub const WNOWAIT: c_int = 0x0100_0000;

/// Non-POSIX, see <https://www.man7.org/linux/man-pages/man2/waitpid.2.html>.
///
/// Do not wait for children of other threads in the same thread group.
pub const __WNOTHREAD: c_int = 0x2000_0000;
/// Non-POSIX, see <https://www.man7.org/linux/man-pages/man2/waitpid.2.html>.
///
/// Wait for all children regardless of type ("clone" or "non-clone").
pub const __WALL: c_int = 0x4000_0000;
/// Non-POSIX, see <https://www.man7.org/linux/man-pages/man2/waitpid.2.html>.
///
/// Wait for "clone" children only.
#[expect(overflowing_literals, reason = "intentional")]
pub const __WCLONE: c_int = 0x8000_0000;

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/wait.html>.
///
/// Obtains status information pertaining to one of the caller's child
/// processes.
///
/// If returning because the status of a child process is available, returns a
/// value equal to the process ID of the child process for which status is
/// reported. If returning due to the delivery of a signal to the calling
/// process, returns `-1` and sets errno to `EINTR`. If otherwise failing,
/// returns `-1` and sets errno.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wait(stat_loc: *mut c_int) -> pid_t {
    unsafe { waitpid(!0, stat_loc, 0) }
}

/// The kind of the `id` of [`waitid()`]: any child, the child of a process
/// ID, or the children of a process group ID.
pub type idtype_t = c_int;
/// Any child, `id` ignored.
pub const P_ALL: idtype_t = 0;
/// The child whose process ID is `id`.
pub const P_PID: idtype_t = 1;
/// The children whose process group ID is `id`.
pub const P_PGID: idtype_t = 2;

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/waitid.html>.
///
/// Waits for a change of the state of a child that `idtype` and `id`
/// name, as `options` say, and describes it in `infop`.
///
/// Returns `0`, with `si_pid` 0 in `infop` for `WNOHANG` when no child
/// changed state; on failure returns `-1` and sets errno.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn waitid(
    idtype: idtype_t,
    id: id_t,
    infop: *mut siginfo_t,
    options: c_int,
) -> c_int {
    Sys::waitid(idtype, id, infop, options)
        .map(|()| 0)
        .or_minus_one_errno()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/waitpid.html>.
///
/// Obtains status information pertaining to one of the caller's child
/// processes.
///
/// If returning because the status of a child process is available, returns a
/// value equal to the process ID of the child process for which status is
/// reported. If returning due to the delivery of a signal to the calling
/// process, returns `-1` and sets errno to `EINTR`. if invoked with `WNOHANG`
/// set in `options`, it has at least one child process specified by `pid` for
/// wchich status is not available, and status is not available for any process
/// specified by `pid`, `0` is returned. If otherwise failing, returns `-1` and
/// sets errno.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn waitpid(pid: pid_t, stat_loc: *mut c_int, options: c_int) -> pid_t {
    Sys::waitpid(pid, unsafe { Out::nullable(stat_loc) }, options).or_minus_one_errno()
}

/// Non-POSIX (BSD), see <https://www.man7.org/linux/man-pages/man2/wait4.2.html>: `waitpid`
/// that fills `rusage` with the processor times of the child. `wait3` is this call for any
/// child. The times are the growth of the times of the waited-for children
/// (`getrusage(RUSAGE_CHILDREN)`) across the reap, so they hold the child's own waited-for
/// children too; a child that another thread reaps within the reap is counted as well. The
/// other fields are zero.
/// cbindgen:ignore
#[unsafe(no_mangle)]
pub unsafe extern "C" fn wait4(
    pid: pid_t,
    stat_loc: *mut c_int,
    options: c_int,
    usage: *mut rusage,
) -> pid_t {
    if usage.is_null() {
        return unsafe { waitpid(pid, stat_loc, options) };
    }
    // The bits waitpid refuses are refused before the first wait.
    if options & !(WNOHANG | WUNTRACED | WCONTINUED) != 0 {
        crate::platform::ERRNO.set(EINVAL);
        return -1;
    }
    let (idtype, id) = match pid {
        -1 => (P_ALL, 0),
        0 => (P_PGID, getpgrp()),
        pid if pid < 0 => (P_PGID, pid.wrapping_neg()),
        pid => (P_PID, pid),
    };
    let mut wanted = WEXITED | (options & (WNOHANG | WCONTINUED)) | WNOWAIT;
    if options & WUNTRACED != 0 {
        wanted |= WSTOPPED;
    }
    loop {
        // Wait without the reap, so that the two readings of the times stand
        // close around it.
        // SAFETY: every field of siginfo_t is a number or a pointer.
        let mut info: siginfo_t = unsafe { core::mem::zeroed() };
        if unsafe { waitid(idtype, id as id_t, &mut info, wanted) } != 0 {
            return -1;
        }
        let child = unsafe { info._sifields.__si_common.si_pid };
        if child == 0 {
            return 0;
        }
        let before = children_usage();
        let status = unsafe { waitpid(child, stat_loc, options | WNOHANG) };
        if status == 0 || status < 0 && crate::platform::ERRNO.get() == ECHILD {
            // Another thread took the report, and with it the child when it
            // had ended. The next wait tells what is left.
            continue;
        }
        if status > 0 {
            let after = children_usage();
            // SAFETY: the caller's record; every field of rusage is a number.
            unsafe {
                usage.write(core::mem::zeroed());
                (*usage).ru_utime = difference(&after.ru_utime, &before.ru_utime);
                (*usage).ru_stime = difference(&after.ru_stime, &before.ru_stime);
            }
        }
        return status;
    }
}

fn children_usage() -> rusage {
    // SAFETY: every field of rusage is a number: zero is a value.
    let mut usage: rusage = unsafe { core::mem::zeroed() };
    let _ = Sys::getrusage(RUSAGE_CHILDREN, Out::from_mut(&mut usage));
    usage
}

fn difference(after: &timeval, before: &timeval) -> timeval {
    let micros = |time: &timeval| i64::from(time.tv_sec) * 1_000_000 + i64::from(time.tv_usec);
    let left = micros(after).saturating_sub(micros(before)).max(0);
    timeval {
        tv_sec: (left / 1_000_000) as _,
        tv_usec: (left % 1_000_000) as _,
    }
}
