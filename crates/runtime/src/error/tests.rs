use super::*;
use crate::fixtures::id;

#[test]
fn resolution_errors_report_the_correct_contract() {
    use ErrorCategory::*;
    let cap = || "a.read".parse::<CapabilityId>().expect("合法能力");
    let cases = [
        (
            RuntimeError::Duplicate(id("a")),
            "runtime.module.duplicate",
            Conflict,
        ),
        (
            RuntimeError::MissingModule(id("a")),
            "runtime.module.not_compiled",
            Configuration,
        ),
        (
            RuntimeError::Missing(id("a"), cap()),
            "runtime.module.dependency_missing",
            Configuration,
        ),
        (
            RuntimeError::Incompatible(id("a"), cap()),
            "runtime.module.incompatible",
            Configuration,
        ),
        (
            RuntimeError::Ambiguous(id("a"), cap(), vec![id("b"), id("c")]),
            "runtime.module.ambiguous",
            Configuration,
        ),
        (
            RuntimeError::InvalidBinding(id("a"), cap()),
            "runtime.module.invalid_binding",
            Configuration,
        ),
        (
            RuntimeError::Cycle(vec![id("a"), id("a")]),
            "runtime.module.cycle",
            Configuration,
        ),
    ];
    for (error, code, category) in cases {
        check(error, code, category);
    }
}

#[test]
fn runtime_failures_are_not_automatically_replayed() {
    use ErrorCategory::*;
    let operation = RuntimeError::Operation(
        id("a"),
        Phase::Stop,
        Box::new(std::io::Error::other("private")),
    );
    let rollback = RuntimeError::Rollback(
        Box::new(RuntimeError::Closed),
        Box::new(RuntimeError::Capacity),
    );
    let cases = [
        (
            RuntimeError::Capacity,
            "runtime.capacity",
            ResourceExhausted,
        ),
        (RuntimeError::Stale, "runtime.stale_revision", Conflict),
        (
            RuntimeError::PendingCleanup,
            "runtime.pending_cleanup",
            Unavailable,
        ),
        (RuntimeError::Closed, "runtime.closed", Unavailable),
        (
            RuntimeError::InvalidState,
            "runtime.invalid_state",
            Internal,
        ),
        (
            RuntimeError::Timeout(Phase::Drain, None),
            "runtime.timeout",
            Timeout,
        ),
        (operation, "runtime.operation_failed", Internal),
        (rollback, "runtime.rollback_failed", Internal),
    ];
    for (error, code, category) in cases {
        check(error, code, category);
    }
}

fn check(error: RuntimeError, code: &str, category: ErrorCategory) {
    assert_eq!(error.metadata().code().as_str(), code);
    assert_eq!(error.metadata().category(), category);
    assert_eq!(error.metadata().retry(), Retry::Never);
    assert!(!format!("{error:?} {error}").contains("private"));
}
