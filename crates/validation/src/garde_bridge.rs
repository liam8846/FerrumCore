use ferrum_error::ErrorCode;

use crate::ValidationErrors;

#[cfg(test)]
mod tests;

const MAX_PATH_BYTES: usize = 256;

fn normalize_path(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > MAX_PATH_BYTES {
        return None;
    }
    let mut normalized = String::with_capacity(raw.len());
    let mut in_index = false;
    for ch in raw.chars() {
        match ch {
            '[' if !in_index => in_index = true,
            ']' if in_index => in_index = false,
            '[' | ']' => return None,
            _ if in_index => {
                if !ch.is_ascii_digit() {
                    return None;
                }
            }
            c if c.is_ascii_alphanumeric() || matches!(c, '_' | '.') => normalized.push(c),
            _ => return None,
        }
    }
    if in_index || normalized.is_empty() || normalized.starts_with('.') || normalized.ends_with('.')
    {
        return None;
    }
    Some(normalized)
}

fn map_entry(
    raw_path: &str,
    allowed: &[(&'static str, ErrorCode)],
    fallback: ErrorCode,
) -> (&'static str, ErrorCode) {
    let Some(normalized) = normalize_path(raw_path) else {
        return ("$", fallback);
    };
    allowed
        .iter()
        .copied()
        .find(|(key, _)| *key == normalized)
        .unwrap_or(("$", fallback))
}

impl ValidationErrors {
    /// 依靜態欄位白名單將 [`garde::Report`] 轉為有界的 [`ValidationErrors`]。
    ///
    /// 會完全丟棄 `garde` 錯誤訊息原文與未列於白名單之動態路徑（一律退回根節點 `"$"`），
    /// 並將陣列索引片段（例如 `items[0].sku`）正規化為 `items.sku` 後比對白名單。
    /// 若報告為空仍會回傳單筆根節點錯誤以維持非空不變條件，最多保留 16 筆並標記截斷狀態。
    ///
    /// ```
    /// use ferrum_error::error_code;
    /// use ferrum_validation::ValidationErrors;
    /// let mut report = garde::Report::new();
    /// report.append(garde::Path::new("items[0].sku"), garde::Error::new("raw secret"));
    /// let allowed = [("items.sku", error_code!("order.invalid_sku"))];
    /// let errors = ValidationErrors::from_garde(&report, &allowed, error_code!("validation.invalid"));
    /// assert_eq!(errors.fields().first().map(|f| f.path()), Some("items.sku"));
    /// assert_eq!(errors.fields().first().map(|f| f.code().as_str()), Some("order.invalid_sku"));
    /// ```
    pub fn from_garde(
        report: &garde::Report,
        allowed: &[(&'static str, ErrorCode)],
        fallback: ErrorCode,
    ) -> Self {
        let mut iter = report.iter();
        let Some((first_path, _)) = iter.next() else {
            return Self::new("$", fallback);
        };
        let (path, code) = map_entry(&first_path.to_string(), allowed, fallback);
        let mut errors = Self::new(path, code);
        for (raw_path, _) in iter {
            let (path, code) = map_entry(&raw_path.to_string(), allowed, fallback);
            if !errors.push(path, code) {
                break;
            }
        }
        errors
    }
}

/// 以預設情境執行 [`garde::Validate`]，失敗時依靜態白名單轉為安全的 [`ValidationErrors`]。
///
/// ```
/// use ferrum_error::error_code;
/// use ferrum_validation::validate_garde;
/// struct Input(bool);
/// impl garde::Validate for Input {
///     type Context = ();
///     fn validate_into(&self, _ctx: &(), parent: &mut dyn FnMut() -> garde::Path, report: &mut garde::Report) {
///         if !self.0 {
///             report.append(parent().join("name"), garde::Error::new("raw"));
///         }
///     }
/// }
/// let allowed = [("name", error_code!("validation.invalid"))];
/// assert!(validate_garde(&Input(true), &allowed, error_code!("validation.invalid")).is_ok());
/// assert!(validate_garde(&Input(false), &allowed, error_code!("validation.invalid")).is_err());
/// ```
pub fn validate_garde<T>(
    value: &T,
    allowed: &[(&'static str, ErrorCode)],
    fallback: ErrorCode,
) -> Result<(), ValidationErrors>
where
    T: garde::Validate,
    T::Context: Default,
{
    value
        .validate()
        .map_err(|report| ValidationErrors::from_garde(&report, allowed, fallback))
}
