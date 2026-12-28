use ferrum_http::{ApiError, CookieValue};
use sha2::{Digest, Sha256};
use std::fmt::Write;

use super::{AuthError, failure};
use crate::SessionDigest;

#[cfg(test)]
mod tests;

pub(super) fn decode(raw: &str) -> Option<[u8; 32]> {
    if raw.len() != 64
        || !raw
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return None;
    }
    let mut result = [0; 32];
    for (slot, pair) in result.iter_mut().zip(raw.as_bytes().as_chunks::<2>().0) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(result)
}

fn hash(raw: &str) -> SessionDigest {
    SessionDigest(Sha256::digest(raw.as_bytes()).into())
}

pub(super) fn digest(value: &CookieValue) -> Option<SessionDigest> {
    let raw = value.expose_secret();
    decode(raw)?;
    Some(hash(raw))
}

pub(super) fn generate() -> Result<(CookieValue, SessionDigest), ApiError> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| failure(AuthError::Unavailable))?;
    let mut raw = String::with_capacity(64);
    for byte in bytes {
        write!(raw, "{byte:02x}").map_err(|_| failure(AuthError::Unavailable))?;
    }
    let digest = hash(&raw);
    Ok((CookieValue::new(raw)?, digest))
}
