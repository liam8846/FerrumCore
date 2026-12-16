//! 在獨立程序驗證全域輸出生命週期與重複初始化。
#![forbid(unsafe_code)]
use ferrum_error::FerrumError;
use ferrum_observability::{IdError, Identifiers, LogError, event, install, request};

#[test]
fn only_one_global_subscriber_is_installed_and_shutdown_flushes_pending_events()
-> Result<(), Box<dyn std::error::Error>> {
    let logs = install()?;
    assert!(install().is_err());
    let code = LogError.metadata().code();
    assert_eq!(code.as_str(), "observability.output_failed");
    assert_eq!(
        IdError.metadata().code().as_str(),
        "observability.id_failed"
    );
    event("test.started", None);
    event("test.failed", Some(code));
    request(
        Identifiers::issue()?,
        "test.operation",
        200,
        std::time::Duration::from_millis(1),
    );
    assert_eq!(logs.dropped(), 0);
    logs.flush()?;
    Ok(())
}
