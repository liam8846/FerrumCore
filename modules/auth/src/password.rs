use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use argon2::{
    Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version,
    password_hash,
};
use secrecy::SecretString;
use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

use crate::{AuthError, Password, PasswordRecord, PasswordService, login::check};

#[cfg(test)]
mod tests;

/// 使用固定 Argon2id v19 參數的有界服務。每個程序應共用同一實例及其複本。
/// 需在啟用計時器的 Tokio 執行環境呼叫。沒有空位時立即回傳 Busy。
#[derive(Clone)]
pub struct Argon2id {
    workers: Arc<Semaphore>,
    blocked: Arc<HashSet<[u8; 32]>>,
}

impl Argon2id {
    /// 接受 1 至 32 個並行工作與 1 至 1,000,000 筆本機封鎖清單項目。
    /// 清單由部署方提供，內容是常見或已洩漏密碼完整 UTF-8 位元組的 SHA-256 摘要。
    /// 空清單或超出預算時回傳 Configuration。每個執行中的工作需約 19 MiB。
    ///
    /// ```
    /// use ferrum_module_auth::Argon2id;
    /// let blocked: Vec<[u8;32]> = Vec::new();
    /// assert!(Argon2id::new(2, blocked).is_err());
    /// ```
    pub fn new(concurrency: usize, blocked: Vec<[u8; 32]>) -> Result<Self, AuthError> {
        if !(1..=32).contains(&concurrency) || !(1..=1_000_000).contains(&blocked.len()) {
            return Err(AuthError::Configuration);
        }
        Ok(Self {
            workers: Arc::new(Semaphore::new(concurrency)),
            blocked: Arc::new(blocked.into_iter().collect()),
        })
    }

    async fn run<T: Send + 'static>(
        &self,
        deadline: Instant,
        work: impl FnOnce() -> Result<T, AuthError> + Send + 'static,
    ) -> Result<T, AuthError> {
        check(deadline)?;
        let permit = self
            .workers
            .clone()
            .try_acquire_owned()
            .map_err(|_| AuthError::Busy)?;
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| AuthError::Unavailable)?;
        let mut tasks = tokio::task::JoinSet::new();
        tasks.spawn_blocking_on(
            move || {
                let _permit = permit;
                check(deadline)?;
                work()
            },
            &runtime,
        );
        let result = tokio::time::timeout_at(deadline.into(), tasks.join_next())
            .await
            .map_err(|_| AuthError::ResultUnknown)?
            .ok_or(AuthError::ResultUnknown)?
            .map_err(|_| AuthError::ResultUnknown)?;
        check(deadline)?;
        result
    }
}

fn engine() -> Result<Argon2<'static>, AuthError> {
    let params = Params::new(19_456, 2, 1, Some(32)).map_err(|_| AuthError::Configuration)?;
    Ok(Argon2::new(Algorithm::Argon2id, Version::V0x13, params))
}

fn derive(password: &Password) -> Result<PasswordHash, AuthError> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|_| AuthError::Unavailable)?;
    engine()?
        .hash_password_with_salt(password.expose_secret().as_bytes(), &salt)
        .map_err(|_| AuthError::Unavailable)
}

fn parse(record: &PasswordRecord) -> Result<PasswordHash, AuthError> {
    let hash = PasswordHash::new(record.expose_secret()).map_err(|_| AuthError::InvalidRecord)?;
    if hash.algorithm != argon2::ARGON2ID_IDENT
        || hash.version != Some(19)
        || hash.params.as_str() != "m=19456,t=2,p=1"
        || !hash.salt.as_ref().is_some_and(|s| s.len() == 16)
        || !hash.hash.as_ref().is_some_and(|h| h.len() == 32)
    {
        return Err(AuthError::InvalidRecord);
    }
    Ok(hash)
}

impl PasswordService for Argon2id {
    async fn hash(
        &self,
        password: Password,
        deadline: Instant,
    ) -> Result<PasswordRecord, AuthError> {
        check(deadline)?;
        let raw = password.expose_secret();
        let digest: [u8; 32] = Sha256::digest(raw.as_bytes()).into();
        if raw.chars().count() < 15 || self.blocked.contains(&digest) {
            return Err(AuthError::PasswordPolicy);
        }
        self.run(deadline, move || {
            PasswordRecord::try_from(SecretString::from(derive(&password)?.to_string()))
        })
        .await
    }

    async fn verify(
        &self,
        password: Password,
        record: Option<PasswordRecord>,
        deadline: Instant,
    ) -> Result<bool, AuthError> {
        self.run(deadline, move || {
            let Some(record) = record else {
                derive(&password)?;
                return Ok(false);
            };
            let parsed = parse(&record)?;
            match engine()?.verify_password(password.expose_secret().as_bytes(), &parsed) {
                Ok(()) => Ok(true),
                Err(password_hash::Error::PasswordInvalid) => Ok(false),
                Err(_) => Err(AuthError::InvalidRecord),
            }
        })
        .await
    }
}
