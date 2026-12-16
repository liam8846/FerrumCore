use super::*;
use proptest::prelude::*;

#[test]
fn unpublishable_fields_are_replaced_without_echoing_them() {
    let code = error_code!("validation.required");
    for path in [
        "",
        "a..b",
        "a\nb",
        "secret value",
        "form.password[9999999999999]",
    ] {
        let report = ValidationErrors::new(path, code);
        assert_eq!(report.fields().first().map(FieldError::path), Some("$"));
        assert_eq!(report.fields().first().map(FieldError::code), Some(code));
        assert_eq!(report.metadata().category(), ErrorCategory::Validation);
        assert_eq!(report.metadata().code().as_str(), "validation.failed");
        assert_eq!(report.to_string(), "輸入未通過驗證");
    }
}

proptest! {
    #[test]
    fn collection_is_bounded_and_signals_actual_omissions(count in 1usize..200) {
        let code = error_code!("validation.required");
        let mut report = ValidationErrors::new("profile.name", code);
        for i in 1..count {
            prop_assert_eq!(report.push("profile.email", code), i < 16);
        }
        prop_assert_eq!(report.fields().len(), count.min(16));
        prop_assert_eq!(report.truncated(), count > 16);
    }
}
