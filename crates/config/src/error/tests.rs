use super::*;

#[test]
fn configuration_failures_have_stable_codes_and_never_retry_implicitly() {
    let cases = [
        (Issue::InvalidDocument, "config.invalid_document"),
        (Issue::ForbiddenSource, "config.forbidden_source"),
        (Issue::DuplicateSource, "config.duplicate_source"),
        (Issue::Capacity, "config.capacity"),
        (Issue::InvalidValue, "config.invalid_value"),
        (Issue::UnsupportedVersion, "config.unsupported_version"),
        (Issue::Unreadable, "config.unreadable"),
    ];
    for (issue, code) in cases {
        let meta = ConfigError::new("$", issue).metadata();
        assert_eq!(meta.code().as_str(), code);
        assert_eq!(meta.category(), ErrorCategory::Configuration);
        assert_eq!(meta.retry(), Retry::Never);
    }
}
