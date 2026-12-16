use ferrum_error::{ErrorCategory, ErrorCode, ErrorMetadata, FerrumError, Retry, error_code};

#[cfg(test)]
mod tests;

/// 不包含欄位值的錯誤。欄位名稱來自程式內宣告的公開契約。
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FieldError {
    path: &'static str,
    code: ErrorCode,
}

impl FieldError {
    fn checked(path: &'static str, code: ErrorCode) -> Self {
        let valid = path.len() <= 128
            && path.split('.').all(|segment| {
                !segment.is_empty()
                    && segment
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
            });
        let path = if valid { path } else { "$" };
        Self { path, code }
    }

    /// 可公開的欄位名稱。非法或過長的路徑一律指向根節點。
    pub fn path(&self) -> &'static str {
        self.path
    }

    /// 欄位規則的穩定錯誤碼。
    pub fn code(&self) -> ErrorCode {
        self.code
    }
}

/// 最多保存 16 筆、每條路徑至多 128 位元組的驗證錯誤。只接受已核准的靜態名稱。
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
#[error("輸入未通過驗證")]
pub struct ValidationErrors {
    fields: Vec<FieldError>,
    truncated: bool,
}

impl ValidationErrors {
    /// 以第一個錯誤建立非空報告。
    ///
    /// ```
    /// use ferrum_error::error_code;
    /// use ferrum_validation::ValidationErrors;
    /// let report = ValidationErrors::new("profile.name", error_code!("validation.required"));
    /// assert_eq!(report.fields().len(), 1);
    /// ```
    pub fn new(path: &'static str, code: ErrorCode) -> Self {
        Self {
            fields: vec![FieldError::checked(path, code)],
            truncated: false,
        }
    }

    /// 加入獨立欄位問題。超出容量時記錄截斷並回傳 false，呼叫端應停止收集。
    ///
    /// ```
    /// use ferrum_error::error_code;
    /// use ferrum_validation::ValidationErrors;
    /// let code = error_code!("validation.required");
    /// let mut report = ValidationErrors::new("email", code);
    /// assert!(report.push("name", code));
    /// ```
    #[must_use]
    pub fn push(&mut self, path: &'static str, code: ErrorCode) -> bool {
        if self.fields.len() >= 16 {
            self.truncated = true;
            return false;
        }
        self.fields.push(FieldError::checked(path, code));
        true
    }

    /// 保留發現順序的錯誤清單。
    pub fn fields(&self) -> &[FieldError] {
        &self.fields
    }

    /// 是否已省略超出上限的問題。
    pub fn truncated(&self) -> bool {
        self.truncated
    }
}

impl FerrumError for ValidationErrors {
    fn metadata(&self) -> ErrorMetadata {
        ErrorMetadata::new(
            error_code!("validation.failed"),
            ErrorCategory::Validation,
            Retry::Never,
        )
    }
}
