use super::*;
use ferrum_error::{ErrorCategory, FerrumError, Retry};
use proptest::prelude::*;

#[test]
fn password_and_record_never_debug_plaintext() {
    let text = "獨立的測試內容 ".repeat(4);
    let password = Password::try_from(SecretString::from(text.clone())).expect("可保留空格");
    assert_eq!(password.expose_secret(), text);
    assert!(!format!("{password:?}").contains(&text));
    let record =
        PasswordRecord::try_from(SecretString::from("synthetic-record")).expect("有界紀錄");
    assert!(!format!("{record:?}").contains("synthetic-record"));
    for bad in [String::new(), "x".repeat(257), "line\nbreak".to_owned()] {
        assert!(PasswordRecord::try_from(SecretString::from(bad)).is_err());
    }
    let info = AuthError::ResultUnknown.metadata();
    assert_eq!(info.category(), ErrorCategory::ResultUnknown);
    assert_eq!(info.retry(), Retry::VerifyFirst);
    assert_eq!(
        AuthError::Denied.metadata().category(),
        ErrorCategory::Unauthenticated
    );
}

#[test]
fn cooldown_doubles_without_extension_and_resets_after_window() {
    let mut window = FailureWindow::default();
    let start = SystemTime::UNIX_EPOCH;
    for _ in 0..5 {
        window.failed(start).expect("計入失敗");
    }
    assert_eq!(window.failed(start), Err(AuthError::Denied));
    let next = start + Duration::from_secs(30);
    assert!(!window.blocked(next));
    window.failed(next).expect("再次失敗");
    assert!(window.blocked(next + Duration::from_secs(59)));
    assert!(!window.blocked(next + Duration::from_secs(60)));
    window
        .failed(start + Duration::from_secs(900))
        .expect("新視窗");
    assert!(!window.blocked(start + Duration::from_secs(900)));
}

proptest! {
    #[test]
    fn names_are_bounded_and_canonical(bytes in prop::collection::vec(32u8..128,0..81)) {
        let raw: String = bytes.into_iter().map(char::from).collect();
        let name = raw.parse::<LoginName>();
        let valid = raw.len() <= 64 && raw.starts_with(|c:char| c.is_ascii_alphanumeric())
            && raw.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c));
        prop_assert_eq!(name.is_ok(),valid);
        if let Ok(value) = name {
            prop_assert_eq!(value.as_str(),raw.to_ascii_lowercase());
            prop_assert!(value.as_str().parse::<LoginName>().is_ok_and(|n| n==value));
        }
    }

    #[test]
    fn unicode_passwords_are_not_truncated(chars in 0usize..150) {
        let raw = "🦀".repeat(chars);
        let result = Password::try_from(SecretString::from(raw.clone()));
        prop_assert_eq!(result.is_ok(),(1..=128).contains(&chars));
        if let Ok(value) = result {prop_assert_eq!(value.expose_secret(),raw);}
    }
}
