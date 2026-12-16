use std::time::Duration;

use ferrum_error::error_code;

use crate::ValidationErrors;

#[cfg(test)]
mod tests;

/// 將整數秒或毫秒轉為 1 毫秒至 5 分鐘的有限期限。
///
/// # 錯誤
/// 缺少單位、前導零、符號、精度損失、溢位或超出界限時拒絕，不自動修正。
///
/// ```
/// use ferrum_validation::parse_timeout;
/// # fn main() -> Result<(), ferrum_validation::ValidationErrors> {
/// assert_eq!(parse_timeout("timeout", "2s")?.as_millis(), 2_000);
/// assert!(parse_timeout("timeout", "500").is_err());
/// # Ok(())
/// # }
/// ```
pub fn parse_timeout(path: &'static str, value: &str) -> Result<Duration, ValidationErrors> {
    let invalid = || ValidationErrors::new(path, error_code!("validation.invalid_timeout"));
    if value.len() > 8 {
        return Err(invalid());
    }
    let (number, factor) = if let Some(number) = value.strip_suffix("ms") {
        (number, 1)
    } else if let Some(number) = value.strip_suffix('s') {
        (number, 1_000)
    } else {
        return Err(invalid());
    };
    if number.starts_with('0') || !number.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    let millis = number
        .parse::<u64>()
        .ok()
        .and_then(|n| n.checked_mul(factor))
        .ok_or_else(invalid)?;
    garde::rules::range::apply(&millis, (Some(1), Some(300_000))).map_err(|_| invalid())?;
    Ok(Duration::from_millis(millis))
}
