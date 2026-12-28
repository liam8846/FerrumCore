use crate::AuthError;
use secrecy::{ExposeSecret, SecretString};
use std::num::NonZeroU64;
use std::str::FromStr;
use std::time::{Duration, SystemTime};

#[cfg(test)]
mod tests;

/// 1 至 64 個 ASCII 英數字或點、底線、連字號，首字必須為英數字。以小寫唯一比對。
#[derive(Clone, Eq, PartialEq, Hash)]
pub struct LoginName(String);

impl FromStr for LoginName {
    type Err = AuthError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        if raw.len() > 64
            || !raw
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
            || !raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
        {
            return Err(AuthError::InvalidName);
        }
        Ok(Self(raw.to_ascii_lowercase()))
    }
}

impl LoginName {
    /// 僅供帳號查詢與唯一鍵使用，不應記錄至日誌。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// 儲存層配置且不可重用的帳號識別碼。
#[derive(Clone, Copy, Eq, PartialEq, Hash)]
pub struct AccountId(pub NonZeroU64);

/// 驗證時讀取的帳號與授權版本。改密碼、變更權限或停用須提升版本。
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct AccountVersion {
    /// 穩定的帳號識別碼。
    pub account: AccountId,
    /// 同一帳號嚴格遞增的版本，不得回繞。
    pub revision: NonZeroU64,
}

/// 登入候選密碼。保留完整 Unicode 原文，空值或超過 128 個字元時拒絕。
#[derive(Debug)]
pub struct Password(SecretString);

impl TryFrom<SecretString> for Password {
    type Error = AuthError;
    fn try_from(secret: SecretString) -> Result<Self, Self::Error> {
        let raw = secret.expose_secret();
        if raw.is_empty() || raw.len() > 512 || raw.chars().count() > 128 {
            return Err(AuthError::Denied);
        }
        Ok(Self(secret))
    }
}

impl Password {
    /// 僅供密碼服務於驗證及雜湊期間借用。
    pub fn expose_secret(&self) -> &str {
        self.0.expose_secret()
    }
}

/// 有界的儲存紀錄。密碼服務仍須檢查 PHC 格式及成本。
#[derive(Clone, Debug)]
pub struct PasswordRecord(SecretString);

impl TryFrom<SecretString> for PasswordRecord {
    type Error = AuthError;
    fn try_from(secret: SecretString) -> Result<Self, Self::Error> {
        let raw = secret.expose_secret();
        if raw.is_empty() || raw.len() > 256 || !raw.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(AuthError::InvalidRecord);
        }
        Ok(Self(secret))
    }
}

impl PasswordRecord {
    /// 僅供持久化或密碼比對，不得回傳至外部。
    pub fn expose_secret(&self) -> &str {
        self.0.expose_secret()
    }
}

/// 已離開儲存交易的認證快照，不持有連線。
#[derive(Clone)]
pub struct Credentials {
    /// 驗證後必須再次核對的版本。
    pub version: AccountVersion,
    /// 受保護的密碼雜湊。
    pub record: PasswordRecord,
}

/// 已知帳號的失敗視窗。以儲存層的時間為準，成功時重設為預設值。
#[derive(Clone, Copy, Default)]
pub struct FailureWindow {
    pub(crate) started: Option<SystemTime>,
    pub(crate) failures: u32,
    pub(crate) blocked_until: Option<SystemTime>,
}

impl FailureWindow {
    /// 冷卻期間不再遞增錯誤計數或延長期限；正確密碼不受此狀態阻擋。
    pub fn blocked(&self, now: SystemTime) -> bool {
        self.blocked_until.is_some_and(|end| now < end)
    }

    /// 15 分鐘內第 5 次失敗起冷卻 30 秒，逐次倍增至最多 900 秒。
    /// 時間溢位時拒絕更新。
    ///
    /// ```
    /// use ferrum_module_auth::FailureWindow;
    /// let mut state = FailureWindow::default();
    /// let now = std::time::SystemTime::UNIX_EPOCH;
    /// for _ in 0..5 { assert!(state.failed(now).is_ok()); }
    /// assert!(state.blocked(now));
    /// ```
    pub fn failed(&mut self, now: SystemTime) -> Result<(), AuthError> {
        if self.blocked(now) {
            return Err(AuthError::Denied);
        }
        let reset = self.started.is_none_or(|start| {
            now.duration_since(start)
                .is_ok_and(|age| age >= Duration::from_secs(900))
        });
        let failures = if reset {
            1
        } else {
            self.failures.saturating_add(1)
        };
        let delay = 30u64 << failures.saturating_sub(5).min(5);
        let until = if failures < 5 {
            None
        } else {
            Some(
                now.checked_add(Duration::from_secs(delay.min(900)))
                    .ok_or(AuthError::Unavailable)?,
            )
        };
        if reset {
            self.started = Some(now);
        }
        self.failures = failures;
        self.blocked_until = until;
        Ok(())
    }
}
