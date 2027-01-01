use super::{PBKDF2_ITERATIONS, gen_salt};
use alloc::string::{String, ToString};
use base64ct::{Base64Bcrypt, Encoding};
use pbkdf2::pbkdf2_hmac;
use sha2::Sha256;

/// `$8$`, relibc's form of PBKDF2-HMAC-SHA256.
///
/// `setting` is `$8$`, the iterations in hexadecimal, `$` and the salt; the
/// salt may end with `$` and a hash, as a stored string does, and an empty
/// setting of the salt takes one of the generator. The result is
/// `$8$iterations$salt$hash`, so a stored string gives itself again for its
/// password.
///
/// None for a setting with no `$` after the iterations, with iterations that
/// are no number or above the limit.
pub fn crypt_pbkdf2(passw: &[u8], setting: &str) -> Option<String> {
    let (iter_str, rest) = setting.get(3..)?.split_once('$')?;

    let actual_salt = if rest.is_empty() {
        gen_salt()?
    } else if cfg!(feature = "break-crypt-stored-hash") {
        rest.to_string()
    } else {
        rest.split('$').next()?.to_string()
    };

    let iter = u32::from_str_radix(iter_str, 16).ok()?;
    if iter > PBKDF2_ITERATIONS {
        return None;
    }
    let mut buffer = [0u8; 32];
    pbkdf2_hmac::<Sha256>(passw, actual_salt.as_bytes(), iter, &mut buffer);

    Some(format!(
        "$8${}${}${}",
        iter_str,
        actual_salt,
        Base64Bcrypt::encode_string(&buffer)
    ))
}
