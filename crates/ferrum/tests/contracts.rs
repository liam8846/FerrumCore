//! 從應用端檢查統一入口與獨立套件使用同一份契約。
#![forbid(unsafe_code)]

use ferrum::error::{ErrorCategory, FerrumError, Retry};
use ferrum::kernel::{KernelError, ModuleId};
use std::collections::HashSet;

#[test]
fn facade_preserves_type_identity_across_crates() -> Result<(), KernelError> {
    let module: ModuleId = "auth".parse::<ferrum_kernel::ModuleId>()?;
    let code: ferrum_error::ErrorCode = ferrum::error::error_code!("auth.invalid_credentials");
    assert_eq!(module.to_string(), "auth");
    assert_eq!(code.as_str(), "auth.invalid_credentials");
    Ok(())
}

#[test]
fn kernel_errors_have_distinct_stable_contracts() {
    use ErrorCategory::{Conflict, Validation};
    let cases = [
        (
            KernelError::InvalidModuleId,
            "kernel.invalid_module_id",
            Validation,
        ),
        (
            KernelError::InvalidCapabilityId,
            "kernel.invalid_capability_id",
            Validation,
        ),
        (
            KernelError::MissingMetadata,
            "kernel.missing_metadata",
            Validation,
        ),
        (
            KernelError::DuplicateOffer,
            "kernel.duplicate_offer",
            Conflict,
        ),
        (
            KernelError::DuplicateRequirement,
            "kernel.duplicate_requirement",
            Conflict,
        ),
    ];
    let mut seen = HashSet::new();
    for (error, code, category) in cases {
        let failure: &dyn FerrumError = &error;
        let metadata = failure.metadata();
        assert!(seen.insert(metadata.code()));
        assert_eq!(metadata.code().as_str(), code);
        assert_eq!(metadata.category(), category);
        assert_eq!(metadata.retry(), Retry::Never);
        assert!(failure.source().is_none());
        assert!(!failure.to_string().is_empty());
    }
}
