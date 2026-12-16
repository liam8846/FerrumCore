use std::fmt;

use crate::{ErrorCategory, ErrorMetadata, FerrumError, Retry};

#[cfg(test)]
mod tests;

/// 已驗證的階層錯誤碼。只接受靜態字串，不把請求值帶入識別碼。
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ErrorCode(&'static str);

impl ErrorCode {
    /// 驗證至少兩段以句點分隔的小寫蛇形名稱。每段以字母開頭。
    ///
    /// # 錯誤
    /// 名稱缺漏、空字詞、非 ASCII 字元或不符合格式時回傳 [`InvalidErrorCode`]。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_error::InvalidErrorCode> {
    /// use ferrum_error::ErrorCode;
    /// assert_eq!(ErrorCode::new("auth.invalid_credentials")?.as_str(), "auth.invalid_credentials");
    /// assert!(ErrorCode::new("auth..invalid").is_err());
    /// # Ok(())
    /// # }
    /// ```
    pub const fn new(value: &'static str) -> Result<Self, InvalidErrorCode> {
        if valid(value) {
            Ok(Self(value))
        } else {
            Err(InvalidErrorCode)
        }
    }

    /// 取得供契約比對的原始名稱，對外揭露前仍須核對允許清單。
    pub const fn as_str(self) -> &'static str {
        self.0
    }

    /// 供 [`error_code!`] 在編譯期間檢查字面值，無效名稱會使編譯失敗。
    ///
    /// ```
    /// use ferrum_error::error_code;
    /// assert_eq!(error_code!("validation.input").as_str(), "validation.input");
    /// ```
    #[doc(hidden)]
    pub const fn literal<T: CodeLiteral>() -> Self {
        const { assert!(valid(T::VALUE), "錯誤碼必須是分層的小寫蛇形名稱") }
        Self(T::VALUE)
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

const fn valid(value: &str) -> bool {
    let mut bytes = value.as_bytes();
    let mut has_namespace = false;
    let mut at_start = true;
    let mut separator = false;
    while let Some((&byte, rest)) = bytes.split_first() {
        match byte {
            b'a'..=b'z' => {}
            b'0'..=b'9' if !at_start => {}
            b'.' if !at_start && !separator => has_namespace = true,
            b'_' if !at_start && !separator => {}
            _ => return false,
        }
        at_start = byte == b'.';
        separator = byte == b'_';
        bytes = rest;
    }
    has_namespace && !at_start && !separator
}

/// 由錯誤碼巨集提供的靜態識別，用於編譯期格式驗證。
#[doc(hidden)]
pub trait CodeLiteral {
    /// 應在編譯期驗證的字面值。
    const VALUE: &'static str;
}

/// 在編譯期驗證錯誤碼。已發布的名稱不得變更原有語意。
///
/// ```
/// use ferrum_error::{ErrorCode, error_code};
/// const DUPLICATE: ErrorCode = error_code!("runtime.module.duplicate");
/// assert_eq!(DUPLICATE.as_str(), "runtime.module.duplicate");
/// ```
///
/// ```compile_fail
/// const INVALID: ferrum_error::ErrorCode = ferrum_error::error_code!("Auth.Missing");
/// ```
#[macro_export]
macro_rules! error_code {
    ($code:literal) => {{
        struct Literal;
        impl $crate::CodeLiteral for Literal {
            const VALUE: &'static str = $code;
        }
        $crate::ErrorCode::literal::<Literal>()
    }};
}

/// 無效的錯誤碼。診斷內容不保留未受信任的原始字串。
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
#[error("錯誤碼必須是分層的小寫蛇形名稱")]
pub struct InvalidErrorCode;

impl FerrumError for InvalidErrorCode {
    fn metadata(&self) -> ErrorMetadata {
        ErrorMetadata::new(
            error_code!("error.invalid_code"),
            ErrorCategory::Validation,
            Retry::Never,
        )
    }
}
