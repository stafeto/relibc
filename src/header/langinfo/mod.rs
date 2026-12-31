//! `langinfo.h` implementation.
//!
//! See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/langinfo.h.html>.

// TODO : involve loading locale data. Currently, the implementation only supports the "C" locale.

use crate::{header::bits_locale_t::locale_t, platform::types::c_int};
use core::ffi::c_char;

// TODO move `nl_item` to nl_types.h (not yet present in relibc) or bits header
/// See <https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/langinfo.h.html>.
///
/// POSIX type for items used with `nl_langinfo`
/// In practice, this is an index into the string table.
pub type nl_item = c_int;

// Static string table for langinfo constants
/// cbindgen:ignore
static STRING_TABLE: [&[u8]; 81] = [
    b"UTF-8\0",                // CODESET
    b"%a %b %e %H:%M:%S %Y\0", // D_T_FMT
    b"%m/%d/%y\0",             // D_FMT
    b"%H:%M:%S\0",             // T_FMT
    b"%I:%M:%S %p\0",          // T_FMT_AMPM
    b"AM\0",                   // AM_STR
    b"PM\0",                   // PM_STR
    b"Sunday\0",               // DAY_1
    b"Monday\0",               // DAY_2
    b"Tuesday\0",              // DAY_3
    b"Wednesday\0",            // DAY_4
    b"Thursday\0",             // DAY_5
    b"Friday\0",               // DAY_6
    b"Saturday\0",             // DAY_7
    b"Sun\0",                  // ABDAY_1
    b"Mon\0",                  // ABDAY_2
    b"Tue\0",                  // ABDAY_3
    b"Wed\0",                  // ABDAY_4
    b"Thu\0",                  // ABDAY_5
    b"Fri\0",                  // ABDAY_6
    b"Sat\0",                  // ABDAY_7
    b"January\0",              // MON_1
    b"February\0",             // MON_2
    b"March\0",                // MON_3
    b"April\0",                // MON_4
    b"May\0",                  // MON_5
    b"June\0",                 // MON_6
    b"July\0",                 // MON_7
    b"August\0",               // MON_8
    b"September\0",            // MON_9
    b"October\0",              // MON_10
    b"November\0",             // MON_11
    b"December\0",             // MON_12
    b"Jan\0",                  // ABMON_1
    b"Feb\0",                  // ABMON_2
    b"Mar\0",                  // ABMON_3
    b"Apr\0",                  // ABMON_4
    b"May\0",                  // ABMON_5
    b"Jun\0",                  // ABMON_6
    b"Jul\0",                  // ABMON_7
    b"Aug\0",                  // ABMON_8
    b"Sep\0",                  // ABMON_9
    b"Oct\0",                  // ABMON_10
    b"Nov\0",                  // ABMON_11
    b"Dec\0",                  // ABMON_12
    b"\0",                     // ERA
    b"\0",                     // ERA_D_FMT
    b"\0",                     // ERA_D_T_FMT
    b"\0",                     // ERA_T_FMT
    b"\0",                     // ALT_DIGITS
    b".\0",                    // RADIXCHAR
    b"\0",                     // THOUSEP
    b"^[yY]\0",                // YESEXPR
    b"^[nN]\0",                // NOEXPR
    b"yes\0",                  // YESSTR
    b"no\0",                   // NOSTR
    b".\0",                    // CRNCYSTR
    // Some languages have alternative names for
    // months. For the "C" locale, we just use one.
    b"January\0",   // ALTMON_1
    b"February\0",  // ALTMON_2
    b"March\0",     // ALTMON_3
    b"April\0",     // ALTMON_4
    b"May\0",       // ALTMON_5
    b"June\0",      // ALTMON_6
    b"July\0",      // ALTMON_7
    b"August\0",    // ALTMON_8
    b"September\0", // ALTMON_9
    b"October\0",   // ALTMON_10
    b"November\0",  // ALTMON_11
    b"December\0",  // ALTMON_12
    b"Jan\0",       // ABALTMON_1
    b"Feb\0",       // ABALTMON_2
    b"Mar\0",       // ABALTMON_3
    b"Apr\0",       // ABALTMON_4
    b"May\0",       // ABALTMON_5
    b"Jun\0",       // ABALTMON_6
    b"Jul\0",       // ABALTMON_7
    b"Aug\0",       // ABALTMON_8
    b"Sep\0",       // ABALTMON_9
    b"Oct\0",       // ABALTMON_10
    b"Nov\0",       // ABALTMON_11
    b"Dec\0",       // ABALTMON_12
];

// Item constants: the values of musl 1.2.5 (series 0.10), which a program built
// for musl carries as numbers. ALTMON_* and ABALTMON_* are relibc's own and take
// the numbers after musl's last item of the time category.

pub const CODESET: nl_item = 0xe;
pub const D_T_FMT: nl_item = 0x20028;
pub const D_FMT: nl_item = 0x20029;
pub const T_FMT: nl_item = 0x2002a;
pub const T_FMT_AMPM: nl_item = 0x2002b;
pub const AM_STR: nl_item = 0x20026;
pub const PM_STR: nl_item = 0x20027;
pub const DAY_1: nl_item = 0x20007;
pub const DAY_2: nl_item = 0x20008;
pub const DAY_3: nl_item = 0x20009;
pub const DAY_4: nl_item = 0x2000a;
pub const DAY_5: nl_item = 0x2000b;
pub const DAY_6: nl_item = 0x2000c;
pub const DAY_7: nl_item = 0x2000d;
pub const ABDAY_1: nl_item = 0x20000;
pub const ABDAY_2: nl_item = 0x20001;
pub const ABDAY_3: nl_item = 0x20002;
pub const ABDAY_4: nl_item = 0x20003;
pub const ABDAY_5: nl_item = 0x20004;
pub const ABDAY_6: nl_item = 0x20005;
pub const ABDAY_7: nl_item = 0x20006;
pub const MON_1: nl_item = 0x2001a;
pub const MON_2: nl_item = 0x2001b;
pub const MON_3: nl_item = 0x2001c;
pub const MON_4: nl_item = 0x2001d;
pub const MON_5: nl_item = 0x2001e;
pub const MON_6: nl_item = 0x2001f;
pub const MON_7: nl_item = 0x20020;
pub const MON_8: nl_item = 0x20021;
pub const MON_9: nl_item = 0x20022;
pub const MON_10: nl_item = 0x20023;
pub const MON_11: nl_item = 0x20024;
pub const MON_12: nl_item = 0x20025;
pub const ABMON_1: nl_item = 0x2000e;
pub const ABMON_2: nl_item = 0x2000f;
pub const ABMON_3: nl_item = 0x20010;
pub const ABMON_4: nl_item = 0x20011;
pub const ABMON_5: nl_item = 0x20012;
pub const ABMON_6: nl_item = 0x20013;
pub const ABMON_7: nl_item = 0x20014;
pub const ABMON_8: nl_item = 0x20015;
pub const ABMON_9: nl_item = 0x20016;
pub const ABMON_10: nl_item = 0x20017;
pub const ABMON_11: nl_item = 0x20018;
pub const ABMON_12: nl_item = 0x20019;
pub const ERA: nl_item = 0x2002c;
pub const ERA_D_FMT: nl_item = 0x2002e;
pub const ERA_D_T_FMT: nl_item = 0x20030;
pub const ERA_T_FMT: nl_item = 0x20031;
pub const ALT_DIGITS: nl_item = 0x2002f;
pub const RADIXCHAR: nl_item = 0x10000;
pub const THOUSEP: nl_item = 0x10001;
pub const YESEXPR: nl_item = 0x50000;
pub const NOEXPR: nl_item = 0x50001;
pub const YESSTR: nl_item = 0x50002; // Legacy
pub const NOSTR: nl_item = 0x50003; // Legacy
pub const CRNCYSTR: nl_item = 0x4000f;
pub const ALTMON_1: nl_item = 0x20032;
pub const ALTMON_2: nl_item = 0x20033;
pub const ALTMON_3: nl_item = 0x20034;
pub const ALTMON_4: nl_item = 0x20035;
pub const ALTMON_5: nl_item = 0x20036;
pub const ALTMON_6: nl_item = 0x20037;
pub const ALTMON_7: nl_item = 0x20038;
pub const ALTMON_8: nl_item = 0x20039;
pub const ALTMON_9: nl_item = 0x2003a;
pub const ALTMON_10: nl_item = 0x2003b;
pub const ALTMON_11: nl_item = 0x2003c;
pub const ALTMON_12: nl_item = 0x2003d;
pub const ABALTMON_1: nl_item = 0x2003e;
pub const ABALTMON_2: nl_item = 0x2003f;
pub const ABALTMON_3: nl_item = 0x20040;
pub const ABALTMON_4: nl_item = 0x20041;
pub const ABALTMON_5: nl_item = 0x20042;
pub const ABALTMON_6: nl_item = 0x20043;
pub const ABALTMON_7: nl_item = 0x20044;
pub const ABALTMON_8: nl_item = 0x20045;
pub const ABALTMON_9: nl_item = 0x20046;
pub const ABALTMON_10: nl_item = 0x20047;
pub const ABALTMON_11: nl_item = 0x20048;
pub const ABALTMON_12: nl_item = 0x20049;

/// The place of an item in the string table.
fn table_index(item: nl_item) -> Option<usize> {
    Some(match item {
        0xe => 0,
        0x10000 => 50,
        0x10001 => 51,
        0x20000 => 14,
        0x20001 => 15,
        0x20002 => 16,
        0x20003 => 17,
        0x20004 => 18,
        0x20005 => 19,
        0x20006 => 20,
        0x20007 => 7,
        0x20008 => 8,
        0x20009 => 9,
        0x2000a => 10,
        0x2000b => 11,
        0x2000c => 12,
        0x2000d => 13,
        0x2000e => 33,
        0x2000f => 34,
        0x20010 => 35,
        0x20011 => 36,
        0x20012 => 37,
        0x20013 => 38,
        0x20014 => 39,
        0x20015 => 40,
        0x20016 => 41,
        0x20017 => 42,
        0x20018 => 43,
        0x20019 => 44,
        0x2001a => 21,
        0x2001b => 22,
        0x2001c => 23,
        0x2001d => 24,
        0x2001e => 25,
        0x2001f => 26,
        0x20020 => 27,
        0x20021 => 28,
        0x20022 => 29,
        0x20023 => 30,
        0x20024 => 31,
        0x20025 => 32,
        0x20026 => 5,
        0x20027 => 6,
        0x20028 => 1,
        0x20029 => 2,
        0x2002a => 3,
        0x2002b => 4,
        0x2002c => 45,
        0x2002e => 46,
        0x2002f => 49,
        0x20030 => 47,
        0x20031 => 48,
        0x20032 => 57,
        0x20033 => 58,
        0x20034 => 59,
        0x20035 => 60,
        0x20036 => 61,
        0x20037 => 62,
        0x20038 => 63,
        0x20039 => 64,
        0x2003a => 65,
        0x2003b => 66,
        0x2003c => 67,
        0x2003d => 68,
        0x2003e => 69,
        0x2003f => 70,
        0x20040 => 71,
        0x20041 => 72,
        0x20042 => 73,
        0x20043 => 74,
        0x20044 => 75,
        0x20045 => 76,
        0x20046 => 77,
        0x20047 => 78,
        0x20048 => 79,
        0x20049 => 80,
        0x4000f => 56,
        0x50000 => 52,
        0x50001 => 53,
        0x50002 => 54,
        0x50003 => 55,
        _ => return None,
    })
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/nl_langinfo.html>.
///
/// Get a string from the langinfo table
///
/// # Safety
/// - Caller must ensure `item` is a valid `nl_item` index.
/// - Returns a pointer to a null-terminated string, or an empty string if the item is invalid.
/// - Compatibility requires mutable pointer to be returned, but it should not be mutated!
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nl_langinfo(item: nl_item) -> *mut c_char {
    lookup(item, crate::header::locale::ctype_is_utf8())
}

/// The string of `item` for a locale whose encoding is UTF-8 or the
/// single-byte one of the C locale, which musl names "ASCII".
fn lookup(item: nl_item, utf8: bool) -> *mut c_char {
    // Validate the item and perform the lookup
    let ptr = if let Some(index) = table_index(item) {
        if index == 0 && !utf8 {
            c"ASCII".as_ptr().cast::<c_char>()
        } else {
            STRING_TABLE[index].as_ptr().cast::<c_char>()
        }
    } else {
        // Return a pointer to an empty string if the item is invalid
        c"".as_ptr().cast::<c_char>()
    };
    // Mutable pointer is required (unsafe!)
    ptr.cast_mut()
}

/// See <https://pubs.opengroup.org/onlinepubs/9799919799/functions/nl_langinfo_l.html>.
///
/// Get a string from the langinfo table
///
/// # Safety
/// - Caller must ensure `item` is a valid `nl_item` index.
/// - Returns a pointer to a null-terminated string, or an empty string if the item is invalid.
/// - Compatibility requires mutable pointer to be returned, but it should not be mutated!
#[unsafe(no_mangle)]
pub unsafe extern "C" fn nl_langinfo_l(item: nl_item, loc: locale_t) -> *mut c_char {
    lookup(item, crate::header::locale::is_utf8(loc))
}
