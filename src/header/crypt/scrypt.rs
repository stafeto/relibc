use super::{SCRYPT_WORK, WORK_MEMORY, gen_salt, room_for};
use crate::platform::types::{c_uchar, c_uint};
use alloc::string::{String, ToString};
use scrypt::{Params, scrypt};

/// The alphabet of `$7$`: the digits of the cost and of the hash.
const DIGITS: &[u8; 64] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// The value of `digits`, six bits each, the lowest first. None for a byte
/// outside `DIGITS`.
fn decode_uint(digits: &[u8]) -> Option<c_uint> {
    digits.iter().rev().try_fold(0, |value: c_uint, &digit| {
        let six = DIGITS.iter().position(|&d| d == digit)?;
        Some((value << 6) | six as c_uint)
    })
}

/// `bytes` in `DIGITS`, three bytes to four digits, the lowest bits first.
fn encode(bytes: &[u8]) -> String {
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let value = chunk
            .iter()
            .rev()
            .fold(0u32, |value, &b| (value << 8) | u32::from(b));
        for i in 0..(chunk.len() * 8).div_ceil(6) {
            out.push(char::from(DIGITS[(value >> (6 * i)) as usize & 63]));
        }
    }
    out
}

/// The salt of `rest`, what follows the cost in a setting: a stored hash gives
/// its salt up to the last `$`, a setting of a new hash is all salt, and an
/// empty one takes a salt of the generator.
fn salt_of(rest: &str) -> Option<String> {
    if rest.is_empty() {
        return gen_salt();
    }
    match rest.rsplit_once('$') {
        Some((salt, _)) if !cfg!(feature = "break-crypt-stored-hash") => Some(salt.to_string()),
        _ => Some(rest.to_string()),
    }
}

/// The bytes of the work memory of the cost 2^`nlog2`, `r`, `p`:
/// 128 * r * (N + p), saturating.
fn work_memory(nlog2: c_uchar, r: c_uint, p: c_uint) -> u64 {
    1u64.checked_shl(u32::from(nlog2))
        .unwrap_or(u64::MAX)
        .saturating_add(u64::from(p))
        .saturating_mul(u64::from(r))
        .saturating_mul(128)
}

/// Whether the cost 2^`nlog2`, `r`, `p` stays within the limits: of the work
/// memory, and of the time, which grows as N * r * p.
fn within_limits(nlog2: c_uchar, r: c_uint, p: c_uint) -> bool {
    let Some(n) = 1u64.checked_shl(u32::from(nlog2)) else {
        return false;
    };
    work_memory(nlog2, r, p) <= WORK_MEMORY
        && n.saturating_mul(u64::from(r)).saturating_mul(u64::from(p)) <= SCRYPT_WORK
}

/// `$7$` as libxcrypt computes it.
///
/// `setting` is `$7$`, one digit of log2 N, five of r, five of p and the salt;
/// the salt may end with `$` and a hash, as a stored string does. The result
/// is the setting up to the salt, `$` and the 43 digits of the 32 bytes of
/// scrypt, so a stored string gives itself again for its password.
///
/// None for a setting that is too short, has a digit outside the alphabet or
/// asks for more than the limits allow, and for a heap with no room.
pub fn crypt_scrypt(passw: &[u8], setting: &str) -> Option<String> {
    let cost = setting.get(3..14)?.as_bytes();
    let nlog2 = c_uchar::try_from(decode_uint(&cost[..1])?).ok()?;
    let r = decode_uint(&cost[1..6])?;
    let p = decode_uint(&cost[6..])?;
    let salt = salt_of(&setting[14..])?;
    if !within_limits(nlog2, r, p) || !room_for(work_memory(nlog2, r, p)) {
        return None;
    }

    let params = Params::new(nlog2, r, p, 32).ok()?;
    let mut output = [0u8; 32];

    scrypt(passw, salt.as_bytes(), &params, &mut output).ok()?;

    Some(format!("{}{}${}", &setting[..14], salt, encode(&output)))
}
