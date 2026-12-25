//! pthread types shared between `threads.h` and `pthread.h`.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/sys_types.h.html>.

use crate::{
    platform::types::{c_long, c_uchar, c_uint},
    pthread_assert_equal_size,
};

/// Used for thread-specific data keys.
pub type pthread_key_t = c_uint;

/// Used for mutexes.
#[repr(C)]
pub union pthread_mutex_t {
    __relibc_internal_size: [c_uchar; 40],
    __relibc_internal_align: c_long,
}
/// Used for condition variables.
#[repr(C)]
pub union pthread_cond_t {
    __relibc_internal_size: [c_uchar; 48],
    __relibc_internal_align: c_long,
}

pthread_assert_equal_size!(pthread_mutex_t, RlctMutex);
pthread_assert_equal_size!(pthread_cond_t, RlctCond);
