use std::{collections::HashSet, io};

use super::*;
use crate::error_code;

#[test]
fn unknown_result_always_requires_verification() {
    let hints = [
        Retry::Never,
        Retry::Safe,
        Retry::Conditional,
        Retry::AfterDelay(Duration::from_secs(1)),
        Retry::VerifyFirst,
    ];
    for hint in hints {
        let meta = ErrorMetadata::new(
            error_code!("account.unknown"),
            ErrorCategory::ResultUnknown,
            hint,
        );
        assert_eq!(meta.retry(), Retry::VerifyFirst);
    }
    assert_eq!(Retry::default(), Retry::Never);
}

#[test]
fn categories_do_not_imply_transport_status_or_retry() {
    use ErrorCategory::*;
    let categories = [
        Validation,
        Unauthenticated,
        Forbidden,
        NotFound,
        Conflict,
        RateLimited,
        ResourceExhausted,
        Timeout,
        Cancelled,
        Unavailable,
        Configuration,
        Unsupported,
        Integrity,
        ResultUnknown,
        Internal,
    ];
    assert_eq!(HashSet::from(categories).len(), 15);
    for category in categories {
        let retry = Retry::AfterDelay(Duration::from_millis(7));
        let code = error_code!("example.failure");
        let metadata = ErrorMetadata::new(code, category, retry);
        assert_eq!(metadata.category(), category);
        assert_eq!(metadata.code(), code);
        if category != ResultUnknown {
            assert_eq!(metadata.retry(), retry);
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("寫入失敗")]
struct WriteFailure(#[from] io::Error);

impl FerrumError for WriteFailure {
    fn metadata(&self) -> ErrorMetadata {
        ErrorMetadata::new(
            error_code!("storage.write_failed"),
            ErrorCategory::Internal,
            Retry::Never,
        )
    }
}

#[test]
fn diagnostic_source_is_retained_outside_metadata() {
    let failure = WriteFailure::from(io::Error::other("internal marker"));
    let error: &dyn FerrumError = &failure;
    assert!(
        error
            .source()
            .is_some_and(|source| source.is::<io::Error>())
    );
    assert_eq!(error.to_string(), "寫入失敗");
    assert!(!format!("{:?}", error.metadata()).contains("internal marker"));
}
