//! `sys/prctl.h` implementation. Non-POSIX (Linux), see
//! <https://www.man7.org/linux/man-pages/man2/prctl.2.html>.

use crate::platform::types::c_int;

/// The system has none of the process controls of `prctl`: fails with `ENOSYS`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn prctl(_option: c_int, mut __valist: ...) -> c_int {
    crate::platform::ERRNO.set(crate::header::errno::ENOSYS);
    -1
}
