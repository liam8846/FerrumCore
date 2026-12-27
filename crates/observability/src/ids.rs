use std::time::{SystemTime, UNIX_EPOCH};

use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};
use uuid::{Builder, Uuid};

#[cfg(test)]
mod tests;

/// 無法取得有效時間或系統亂數。服務應拒絕開始這筆工作。
#[derive(Debug, thiserror::Error)]
#[error("無法產生請求識別碼")]
pub struct IdError;

impl FerrumError for IdError {
    fn metadata(&self) -> ErrorMetadata {
        ErrorMetadata::new(
            error_code!("observability.id_failed"),
            ErrorCategory::Unavailable,
            Retry::Never,
        )
    }
}

/// 獨立產生的內部請求識別與可公開追蹤識別。兩者均不得作為授權憑據。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identifiers {
    request: Uuid,
    trace: Uuid,
}

impl Identifiers {
    /// 用系統時間及安全亂數來源建立 UUID v7 與獨立的 UUID v4。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_observability::IdError> {
    /// let ids = ferrum_observability::Identifiers::issue()?;
    /// assert_eq!(ids.request_id().len(), 36);
    /// # Ok(())
    /// # }
    /// ```
    pub fn issue() -> Result<Self, IdError> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| IdError)?;
        let millis = u64::try_from(now.as_millis()).map_err(|_| IdError)?;
        let mut entropy = [0u8; 26];
        getrandom::fill(&mut entropy).map_err(|_| IdError)?;
        let (req_slice, trace_slice) = entropy.split_at(10);
        let request: [u8; 10] = req_slice.try_into().map_err(|_| IdError)?;
        let trace: [u8; 16] = trace_slice.try_into().map_err(|_| IdError)?;
        Self::from_parts(millis, request, trace)
    }

    /// 由受信任的時鐘與獨立亂數來源組裝。超出 48 位元時間範圍時拒絕。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_observability::IdError> {
    /// let fixed = ferrum_observability::Identifiers::from_parts(0, [1;10], [2;16])?;
    /// assert_eq!(fixed.trace_id(), "02020202020242028202020202020202");
    /// # Ok(())
    /// # }
    /// ```
    pub fn from_parts(millis: u64, request: [u8; 10], trace: [u8; 16]) -> Result<Self, IdError> {
        if millis >= 1 << 48 {
            return Err(IdError);
        }
        Ok(Self {
            request: Builder::from_unix_timestamp_millis(millis, &request).into_uuid(),
            trace: Builder::from_random_bytes(trace).into_uuid(),
        })
    }

    /// 將內部請求識別寫入呼叫端提供的堆疊緩衝區，避免額外配置字串。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_observability::IdError> {
    /// let ids = ferrum_observability::Identifiers::from_parts(0, [1; 10], [2; 16])?;
    /// let mut buf = [0u8; 36];
    /// assert_eq!(ids.encode_request_id(&mut buf).len(), 36);
    /// # Ok(())
    /// # }
    /// ```
    pub fn encode_request_id<'a>(&self, buffer: &'a mut [u8; 36]) -> &'a str {
        self.request.hyphenated().encode_lower(buffer)
    }

    /// 將追蹤識別寫入呼叫端提供的堆疊緩衝區，避免額外配置字串。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_observability::IdError> {
    /// let ids = ferrum_observability::Identifiers::from_parts(0, [1; 10], [2; 16])?;
    /// let mut buf = [0u8; 32];
    /// assert_eq!(ids.encode_trace_id(&mut buf), "02020202020242028202020202020202");
    /// # Ok(())
    /// # }
    /// ```
    pub fn encode_trace_id<'a>(&self, buffer: &'a mut [u8; 32]) -> &'a str {
        self.trace.simple().encode_lower(buffer)
    }

    /// 內部請求識別，採有連字號的 UUID。
    pub fn request_id(&self) -> String {
        let mut buffer = [0u8; 36];
        self.encode_request_id(&mut buffer).to_owned()
    }

    /// 可提供給用戶端的非零追蹤識別，固定為 32 個小寫十六進位字元。
    pub fn trace_id(&self) -> String {
        let mut buffer = [0u8; 32];
        self.encode_trace_id(&mut buffer).to_owned()
    }
}
