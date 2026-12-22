//UTF implementation parts for wchar.h.
//Partially ported from the Sortix libc

use core::{char, slice, str};

use crate::{
    casting::CCharPtrToU8,
    header::errno,
    platform::{
        self,
        types::{c_char, wchar_t},
    },
};

use super::mbstate_t;

// Based on
// https://github.com/rust-lang/rust/blob/f24ce9b/library/core/src/str/validations.rs#L232-L257,
// because apparently somebody removed the `pub use` statement from `core::str`.

// https://tools.ietf.org/html/rfc3629
static UTF8_CHAR_WIDTH: [u8; 256] = [
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, // 0x1F
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, // 0x3F
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, // 0x5F
    1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1,
    1, // 0x7F
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, // 0x9F
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, // 0xBF
    0, 0, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2,
    2, // 0xDF
    3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, 3, // 0xEF
    4, 4, 4, 4, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, // 0xFF
];

// Given a first byte, determines how many bytes are in this UTF-8 character.
#[inline]
fn utf8_char_width(b: u8) -> usize {
    UTF8_CHAR_WIDTH[usize::from(b)].into()
}

//It's guaranteed that we don't have any nullpointers here
pub unsafe fn mbrtowc(pwc: *mut wchar_t, s: *const c_char, n: usize, ps: *mut mbstate_t) -> usize {
    if n == 0 {
        return (-2isize).cast_unsigned();
    }
    let state = unsafe { &mut *ps };
    // The locale "C" is single-byte as in musl: a byte above 0x7f is the wide character
    // 0xdf00 plus the byte, which wcrtomb turns back.
    if !crate::header::locale::ctype_is_utf8() {
        let byte = unsafe { CCharPtrToU8::from_const(s) };
        let wc = if byte < 0x80 {
            wchar_t::from(byte)
        } else {
            0xdf00 + wchar_t::from(byte)
        };
        if !pwc.is_null() {
            unsafe { *pwc = wc };
        }
        return usize::from(byte != 0);
    }
    // The bytes of an incomplete sequence an earlier call kept come first.
    let pending = (state.__count_and_surrogate & 0xff) as usize;
    let mut buf = [0u8; 4];
    buf[..4].copy_from_slice(&state.__bytes.to_le_bytes());
    let first = if pending > 0 {
        buf[0]
    } else {
        unsafe { CCharPtrToU8::from_const(s) }
    };
    let size = utf8_char_width(first);
    if size == 0 || pending >= size {
        *state = mbstate_t::new();
        platform::ERRNO.set(errno::EILSEQ);
        return (-1isize).cast_unsigned();
    }
    let take = core::cmp::min(size - pending, n);
    let input = unsafe { slice::from_raw_parts(s.cast::<u8>(), take) };
    buf[pending..pending + take].copy_from_slice(input);
    if pending + take < size {
        // Incomplete: keep what there is and ask for more (no errno).
        let mut kept = [0u8; 4];
        kept[..pending + take].copy_from_slice(&buf[..pending + take]);
        state.__bytes = u32::from_le_bytes(kept);
        state.__count_and_surrogate = (pending + take) as u32;
        return (-2isize).cast_unsigned();
    }
    *state = mbstate_t::new();
    let Ok(wc) = str::from_utf8(&buf[..size]) else {
        platform::ERRNO.set(errno::EILSEQ);
        return (-1isize).cast_unsigned();
    };
    let result: wchar_t = wc.chars().next().expect("wc should not be empty") as wchar_t;
    if !pwc.is_null() {
        unsafe { *pwc = result };
    }
    if result != 0 { take } else { 0 }
}

//It's guaranteed that we don't have any nullpointers here
pub unsafe fn wcrtomb(s: *mut c_char, wc: wchar_t, _ps: *mut mbstate_t) -> usize {
    if !crate::header::locale::ctype_is_utf8() {
        // The single-byte locale "C": the ASCII range and the 0xdf80 to 0xdfff of mbrtowc.
        let byte = match wc {
            0..=0x7f => wc as u8,
            0xdf80..=0xdfff => (wc - 0xdf00) as u8,
            _ => {
                platform::ERRNO.set(errno::EILSEQ);
                return (-1isize).cast_unsigned();
            }
        };
        unsafe { *s.cast::<u8>() = byte };
        return 1;
    }
    let dc = char::from_u32(wc as u32);

    if dc.is_none() {
        platform::ERRNO.set(errno::EILSEQ);
        return (-1isize).cast_unsigned();
    }

    let c = dc.unwrap();
    let size = c.len_utf8();
    let slice = unsafe { slice::from_raw_parts_mut(s.cast::<u8>(), size) };

    c.encode_utf8(slice);

    size
}

/// Gets the encoded length of a character. It is used to recognize wide characters
pub fn get_char_encoded_length(first_byte: u8) -> Option<usize> {
    if first_byte >> 7 == 0 {
        Some(1)
    } else if first_byte >> 5 == 6 {
        Some(2)
    } else if first_byte >> 4 == 0xe {
        Some(3)
    } else if first_byte >> 3 == 0x1e {
        Some(4)
    } else {
        None
    }
}
