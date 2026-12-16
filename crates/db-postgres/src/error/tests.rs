use super::*;

#[test]
fn diagnostics_contain_only_the_safe_classification() {
    let source = sqlx::Error::Protocol("sensitive-invalid-value".into());
    let error = PostgresError::from(source);
    assert!(!format!("{error:?} {error}").contains("sensitive-invalid-value"));
    assert_eq!(error.metadata(), Failure::Unavailable.metadata());
    assert_eq!(
        PostgresError::from(sqlx::Error::PoolTimedOut),
        Failure::Timeout.into()
    );
    assert_eq!(
        PostgresError::from(sqlx::Error::RowNotFound),
        Failure::NotFound.into()
    );
    assert_eq!(
        PostgresError::from(sqlx::Error::ColumnDecode {
            index: "0".into(),
            source: Box::new(std::io::Error::other("decode")),
        }),
        Failure::Incompatible.into()
    );
    assert_eq!(PostgresError::Settings.metadata().retry(), Retry::Never);
    assert_eq!(PostgresError::Locked.metadata().retry(), Retry::Conditional);
    let error = PostgresError::from(MigrationError::Unfinished);
    assert_eq!(error.metadata(), MigrationError::Unfinished.metadata());
    for (issue, expected_code) in [
        (SettingsIssue::MissingEnv, "postgres.missing_env"),
        (SettingsIssue::InvalidHost, "postgres.invalid_host"),
        (SettingsIssue::InvalidPort, "postgres.invalid_port"),
        (
            SettingsIssue::InvalidDatabaseName,
            "postgres.invalid_database_name",
        ),
        (
            SettingsIssue::InvalidInstances,
            "postgres.invalid_instances",
        ),
        (SettingsIssue::InvalidBudget, "postgres.invalid_budget"),
        (
            SettingsIssue::CaFileUnreadable,
            "postgres.ca_file_unreadable",
        ),
        (SettingsIssue::InvalidCaPem, "postgres.invalid_ca_pem"),
        (
            SettingsIssue::PasswordFileUnreadable,
            "postgres.password_file_unreadable",
        ),
        (
            SettingsIssue::InvalidPasswordFile,
            "postgres.invalid_password_file",
        ),
        (SettingsIssue::ForbiddenPgEnv, "postgres.forbidden_pg_env"),
    ] {
        let err = PostgresError::from(issue);
        assert_eq!(err.metadata().code().as_str(), expected_code);
        assert_eq!(err.metadata().category(), ErrorCategory::Configuration);
        assert_eq!(err.metadata().retry(), Retry::Never);
    }
}

#[test]
fn uncertain_commit_never_advises_an_immediate_retry() {
    for error in [sqlx::Error::PoolClosed, sqlx::Error::PoolTimedOut] {
        let mapped = commit_failure(error);
        assert_eq!(mapped, Failure::CommitUnknown.into());
        assert_eq!(mapped.metadata().retry(), Retry::VerifyFirst);
    }
}

#[test]
fn sqlstate_mapping_preserves_conflict_and_permission_semantics() {
    for (code, failure) in [
        ("23505", Failure::Duplicate),
        ("23503", Failure::Relation),
        ("23514", Failure::Constraint),
        ("40001", Failure::Serialization),
        ("40P01", Failure::Deadlock),
        ("42501", Failure::Denied),
        ("57014", Failure::Timeout),
        ("55P03", Failure::Timeout),
        ("42P01", Failure::Incompatible),
        ("xxxxx", Failure::Unavailable),
    ] {
        assert_eq!(classify(code), failure);
    }
}
