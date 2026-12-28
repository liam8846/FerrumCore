use ferrum_error::error_code;
use garde::{Error, Path, Report};
use proptest::prelude::*;

use super::*;

#[test]
fn maps_whitelisted_paths_normalizes_indices_and_drops_raw_messages() {
    let mut report = Report::new();
    report.append(Path::new("email"), Error::new("SECRET_RAW_VALUE"));
    report.append(Path::new("items[0].sku"), Error::new("PRIVATE_SKU"));
    report.append(
        Path::new("matrix[12][3].value"),
        Error::new("HIDDEN_DETAIL"),
    );
    report.append(Path::new("unknown_field"), Error::new("SECRET_UNKNOWN"));
    let allowed = [
        ("email", error_code!("user.invalid_email")),
        ("items.sku", error_code!("order.invalid_sku")),
        ("matrix.value", error_code!("matrix.invalid_value")),
    ];
    let fallback = error_code!("validation.invalid");
    let errors = ValidationErrors::from_garde(&report, &allowed, fallback);
    let pairs: Vec<_> = errors
        .fields()
        .iter()
        .map(|item| (item.path(), item.code().as_str()))
        .collect();
    assert_eq!(
        pairs,
        vec![
            ("email", "user.invalid_email"),
            ("items.sku", "order.invalid_sku"),
            ("matrix.value", "matrix.invalid_value"),
            ("$", "validation.invalid"),
        ]
    );
    assert!(!errors.truncated());
    let debug = format!("{errors:?} {errors}");
    for secret in [
        "SECRET_RAW_VALUE",
        "PRIVATE_SKU",
        "HIDDEN_DETAIL",
        "SECRET_UNKNOWN",
        "unknown_field",
    ] {
        assert!(!debug.contains(secret));
    }
}

#[test]
fn empty_report_and_excess_errors_preserve_bounds() {
    let fallback = error_code!("validation.invalid");
    let empty = ValidationErrors::from_garde(&Report::new(), &[], fallback);
    assert_eq!(empty.fields().len(), 1);
    assert_eq!(empty.fields().first().map(|f| f.path()), Some("$"));
    assert_eq!(empty.fields().first().map(|f| f.code()), Some(fallback));
    assert!(!empty.truncated());

    let mut report = Report::new();
    for index in 0..20 {
        report.append(
            Path::new(format!("items[{index}].sku")),
            Error::new("secret"),
        );
    }
    let allowed = [("items.sku", error_code!("order.invalid_sku"))];
    let bounded = ValidationErrors::from_garde(&report, &allowed, fallback);
    assert_eq!(bounded.fields().len(), 16);
    assert!(bounded.truncated());
}

struct SampleInput {
    valid: bool,
}

impl garde::Validate for SampleInput {
    type Context = ();

    fn validate_into(
        &self,
        _ctx: &Self::Context,
        parent: &mut dyn FnMut() -> Path,
        report: &mut Report,
    ) {
        if !self.valid {
            report.append(parent().join("name"), Error::new("DO_NOT_LEAK"));
        }
    }
}

#[test]
fn validate_garde_helper_converts_errors_safely() {
    let allowed = [("name", error_code!("demo.invalid_name"))];
    let fallback = error_code!("validation.invalid");
    assert!(validate_garde(&SampleInput { valid: true }, &allowed, fallback).is_ok());
    let err =
        validate_garde(&SampleInput { valid: false }, &allowed, fallback).expect_err("必須拒絕");
    assert_eq!(err.fields().first().map(|f| f.path()), Some("name"));
    assert_eq!(
        err.fields().first().map(|f| f.code().as_str()),
        Some("demo.invalid_name")
    );
    assert!(!format!("{err:?} {err}").contains("DO_NOT_LEAK"));
}

proptest! {
    #[test]
    fn arbitrary_paths_never_panic_and_unlisted_fall_back_to_root(
        raw in proptest::collection::vec(
            proptest::sample::select(vec!['a', 'i', 't', 'e', 'm', 's', 'k', 'u', '.', '[', ']', '0', '9', '-', '/', '\n']),
            0..320,
        )
    ) {
        let raw: String = raw.into_iter().collect();
        let fallback = error_code!("validation.invalid");
        let allowed = [("items.sku", error_code!("order.invalid_sku"))];
        let (path, code) = map_entry(&raw, &allowed, fallback);
        if path != "items.sku" {
            prop_assert_eq!(path, "$");
            prop_assert_eq!(code, fallback);
        } else {
            prop_assert_eq!(code.as_str(), "order.invalid_sku");
        }
    }
}
