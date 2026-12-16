use proptest::prelude::*;

use super::*;
use crate::error_code;

#[test]
fn accepted_literals_round_trip_without_allocation() -> Result<(), InvalidErrorCode> {
    for code in ["a.b", "v2.account_1", "runtime.module.duplicate", "a.b.c_d"] {
        let parsed = ErrorCode::new(code)?;
        assert_eq!(parsed.as_str(), code);
        assert_eq!(parsed.to_string(), code);
        assert!(std::ptr::eq(parsed.as_str(), code));
    }
    Ok(())
}

#[test]
fn invalid_codes_do_not_reveal_input() {
    for raw in [
        "", "single", "a.", ".b", "a..b", "a.b.", "a.b_", "a_.b", "a._b", "1a.b", "a.1b", "a.a__b",
        "A.b", "a.錯", "a.b-c", "a.b\n", "a.b\0", "a.b_.c",
    ] {
        assert_eq!(ErrorCode::new(raw), Err(InvalidErrorCode));
    }
    let error = ErrorCode::new("A.private_value").expect_err("大寫開頭必須拒絕");
    assert!(!format!("{error:?} {error}").contains("private_value"));
    assert_eq!(error.metadata().code(), error_code!("error.invalid_code"));
    assert_eq!(error.metadata().retry(), Retry::Never);
    assert_eq!(error.metadata().category(), ErrorCategory::Validation);
}

fn reference_segment(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && !name.ends_with('_')
        && !name.contains("__")
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

proptest! {
    #[test]
    fn arbitrary_segments_match_hierarchical_grammar(
        chars in prop::collection::vec(prop::sample::select(
            vec!['a', 'b', 'z', '0', '9', '.', '_', 'A', '字', '\0']
        ), 0..64)
    ) {
        let value: String = chars.into_iter().collect();
        let expected = value.contains('.') && value.split('.').all(reference_segment);
        prop_assert_eq!(valid(&value), expected);
    }

    #[test]
    fn valid_namespaces_remain_valid_when_nested(
        words in prop::collection::vec(prop::collection::vec(b'a'..=b'z', 1..16), 2..12)
    ) {
        let words: Vec<String> = words.into_iter()
            .map(|word| word.into_iter().map(char::from).collect())
            .collect();
        prop_assert!(valid(&words.join(".")));
    }
}
