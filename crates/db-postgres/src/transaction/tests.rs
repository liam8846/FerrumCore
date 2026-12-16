use ferrum_error::{ErrorCategory, FerrumError, Retry};
use std::error::Error;

use super::*;

#[test]
fn only_explicit_transaction_modes_are_used() {
    for (level, suffix) in [
        (Isolation::ReadCommitted, "READ COMMITTED"),
        (Isolation::RepeatableRead, "REPEATABLE READ"),
        (Isolation::Serializable, "SERIALIZABLE"),
    ] {
        assert_eq!(begin(level), format!("BEGIN ISOLATION LEVEL {suffix}"));
    }
}

#[test]
fn transaction_error_preserves_domain_and_database_metadata() {
    let db_err: TransactionError<PostgresError> = Failure::NotFound.into();
    assert_eq!(db_err.metadata().category(), ErrorCategory::NotFound);
    assert_eq!(db_err.metadata().retry(), Retry::Never);
    assert!(db_err.source().is_some());
    let app_err: TransactionError<PostgresError> =
        TransactionError::Application(PostgresError::Locked);
    assert_eq!(app_err.metadata().category(), ErrorCategory::Conflict);
    assert!(app_err.source().is_some());
}
