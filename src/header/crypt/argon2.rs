use super::{ARGON2_WORK, NO_MEMORY, WORK_MEMORY};
use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use argon2::{
    Algorithm, Argon2, Block, Params, Version,
    password_hash::{Output, PasswordHash},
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
    let algorithm = Algorithm::try_from(hash.algorithm).ok()?;
    let version = match hash.version {
        Some(version) => Version::try_from(version).ok()?,
        None => Version::default(),
    };
    let (Some(salt), Some(expected)) = (hash.salt, hash.hash) else {
        return None;
    };
    let mut salt_bytes = [0u8; 64];
    let salt_bytes = salt.decode_b64(&mut salt_bytes).ok()?;
    // The work memory is allocated here, where the request can fail: the
    // crate's own allocation would end the process.
    let mut memory: Vec<Block> = Vec::new();
    if memory.try_reserve_exact(params.block_count()).is_err() {
        NO_MEMORY.set(true);
        return None;
    }
    memory.resize(params.block_count(), Block::new());
    let argon2 = Argon2::new(algorithm, version, params);
    let computed = Output::init_with(expected.len(), |out| {
        Ok(argon2.hash_password_into_with_memory(key, salt_bytes, out, &mut memory)?)
    })
    .ok()?;

    // Output compares in constant time.
    (computed == expected).then(|| setting.to_string())
}
