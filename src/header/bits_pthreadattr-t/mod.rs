//! `pthread_attr_t` from `sys/types.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/sys_types.h.html>.

use crate::{
    platform::types::{c_uchar, size_t},
    pthread_assert_equal_size,
};

/// Used to identify a thread attribute object.
#[repr(C)]
pub union pthread_attr_t {
    // 56 bytes, as in musl 1.2.5 for aarch64: the attributes keep the
    // priority of the scheduling parameter, the policy, the inheritance, the
    // scope, the detach state and the stack (address, size, guard).
    __relibc_internal_size: [c_uchar; 56],
    __relibc_internal_align: size_t,
}

pthread_assert_equal_size!(pthread_attr_t, RlctAttr);

#[cfg(target_pointer_width = "64")]
const _: () = assert!(core::mem::size_of::<pthread_attr_t>() == 56);
