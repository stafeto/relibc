use super::{ARGON2_WORK, WORK_MEMORY, room_for};
use alloc::string::{String, ToString};
use argon2::{
    Argon2, Params,
    password_hash::{PasswordHash, PasswordVerifier},
};

pub fn crypt_argon2(key: &[u8], setting: &str) -> Option<String> {
    let hash = PasswordHash::new(setting).ok()?;
    let params = Params::try_from(&hash).ok()?;
    let kibibytes = u64::from(params.m_cost());
    if kibibytes * 1024 > WORK_MEMORY
        || kibibytes.saturating_mul(u64::from(params.t_cost())) > ARGON2_WORK
    {
        return None;
    }
    if !room_for(kibibytes * 1024) {
        return None;
    }
    let argon2 = Argon2::default();

    if argon2.verify_password(key, &hash).is_ok() {
        Some(setting.to_string())
    } else {
        None
    }
}
