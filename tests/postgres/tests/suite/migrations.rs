use ferrum_db::{Failure, Isolation};
use ferrum_db_postgres::{PostgresError, Role};
use ferrum_migration::{Migration, MigrationError, Plan, Revision};
use ferrum_module_example::migrations;

use super::{
    Result,
    fixture::{Fixture, deadline},
};

pub(super) async fn upgrade(fixture: &Fixture<'_>) -> Result {
    let plan = migrations()?;
    let service = fixture.connect(Role::Service).await?;
    let writer = fixture.connect(Role::Migrator).await?;
    assert_eq!(
        service.compatible(&plan).await,
        Err(Failure::Incompatible.into())
    );
    assert_eq!(service.migrate(&plan).await, Err(Failure::Denied.into()));
    let previous = Plan::new(plan.ordered().iter().take(1).cloned())?;
    assert_eq!(writer.migrate(&previous).await?, 1);
    assert_eq!(
        service.compatible(&plan).await,
        Err(MigrationError::Missing.into())
    );
    assert_eq!(writer.migrate(&plan).await?, 1);
    assert_eq!(writer.migrate(&plan).await?, 0);
    assert_eq!(
        service.compatible(&previous).await,
        Err(MigrationError::History.into())
    );
    service.compatible(&plan).await?;
    let denied = service
        .transaction(Isolation::ReadCommitted, deadline(), async |conn| {
            sqlx::query("UPDATE ferrum_meta.migrations SET checksum=checksum WHERE false")
                .execute(conn)
                .await
        })
        .await;
    assert_eq!(denied.err(), Some(Failure::Denied.into()));
    let mut admin = fixture.admin().await?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM ferrum_meta.migrations WHERE outcome='applied'
         AND started_at <= finished_at AND octet_length(checksum)=32",
    )
    .fetch_one(&mut admin)
    .await?;
    assert_eq!(count, 2);
    writer.close().await?;
    service.close().await?;
    Ok(())
}

pub(super) async fn concurrent(fixture: &Fixture<'_>) -> Result {
    let first = fixture.connect(Role::Migrator).await?;
    let second = fixture.connect(Role::Migrator).await?;
    let plan = migrations()?;
    let mut control = fixture.admin().await?;
    sqlx::query("SELECT pg_advisory_lock(1178949965,1)")
        .execute(&mut control)
        .await?;
    assert_eq!(first.migrate(&plan).await, Err(PostgresError::Locked));
    sqlx::query("SELECT pg_advisory_unlock(1178949965,1)")
        .execute(&mut control)
        .await?;
    let (a, b) = tokio::join!(first.migrate(&plan), second.migrate(&plan));
    let mut changes = 0;
    for attempt in [a, b] {
        match attempt {
            Err(PostgresError::Locked) => {}
            other => changes += other?,
        }
    }
    assert_eq!(changes, 2);
    first.compatible(&plan).await?;
    assert_eq!(second.migrate(&plan).await?, 0);
    first.close().await?;
    second.close().await?;
    Ok(())
}

pub(super) async fn history(fixture: &Fixture<'_>) -> Result {
    let writer = fixture.connect(Role::Migrator).await?;
    let service = fixture.connect(Role::Service).await?;
    let plan = migrations()?;
    writer.migrate(&plan).await?;
    let mut admin = fixture.admin().await?;
    sqlx::query("UPDATE ferrum_meta.migrations SET checksum = decode(repeat('00',32),'hex') WHERE version=1")
        .execute(&mut admin).await?;
    assert_eq!(
        service.compatible(&plan).await,
        Err(MigrationError::Checksum.into())
    );
    assert_eq!(
        writer.migrate(&plan).await,
        Err(MigrationError::Checksum.into())
    );
    sqlx::query("DELETE FROM ferrum_meta.migrations WHERE version=1")
        .execute(&mut admin)
        .await?;
    assert_eq!(
        service.compatible(&plan).await,
        Err(MigrationError::History.into())
    );
    sqlx::query("UPDATE ferrum_meta.migrations SET outcome='running',finished_at=NULL")
        .execute(&mut admin)
        .await?;
    assert_eq!(
        writer.migrate(&plan).await,
        Err(MigrationError::Unfinished.into())
    );
    service.close().await?;
    writer.close().await?;
    Ok(())
}

pub(super) async fn interrupted(fixture: &Fixture<'_>) -> Result {
    let writer = fixture.connect(Role::Migrator).await?;
    let plan = Plan::new([
        Migration::new(Revision::new("first", 1)?, "CREATE SCHEMA initial", [])?,
        Migration::new(
            Revision::new("second", 1)?,
            "CREATE TABLE initial.bad (id unknown_type)",
            [Revision::new("first", 1)?],
        )?,
        Migration::new(
            Revision::new("second", 2)?,
            "CREATE TABLE initial.skipped (id int)",
            [],
        )?,
    ])?;
    assert!(writer.migrate(&plan).await.is_err());
    let mut admin = fixture.admin().await?;
    let outcomes: Vec<String> =
        sqlx::query_scalar("SELECT outcome FROM ferrum_meta.migrations ORDER BY module,version")
            .fetch_all(&mut admin)
            .await?;
    assert_eq!(outcomes, ["applied", "failed"]);
    assert_eq!(
        writer.migrate(&plan).await,
        Err(MigrationError::Unfinished.into())
    );
    let absent: bool = sqlx::query_scalar(
        "SELECT to_regclass('initial.bad') IS NULL AND to_regclass('initial.skipped') IS NULL",
    )
    .fetch_one(&mut admin)
    .await?;
    assert!(absent);
    writer.close().await?;
    Ok(())
}

pub(super) async fn non_transactional(fixture: &Fixture<'_>) -> Result {
    let writer = fixture.connect(Role::Migrator).await?;
    let service = fixture.connect(Role::Service).await?;
    let base = migrations()?;
    let idx = Migration::non_transactional(
        Revision::new("example", 3)?,
        "-- 線上建立非同步索引\nCREATE INDEX CONCURRENTLY idx_greetings_msg ON ferrum_example.greetings (message)",
        [],
    )?;
    let plan = Plan::new(base.ordered().iter().cloned().chain([idx]))?;
    assert_eq!(writer.migrate(&plan).await?, 3);
    service.compatible(&plan).await?;
    let mut admin = fixture.admin().await?;
    let valid: bool = sqlx::query_scalar(
        "SELECT indisvalid FROM pg_index WHERE indexrelid = to_regclass('ferrum_example.idx_greetings_msg')",
    )
    .fetch_one(&mut admin)
    .await?;
    assert!(valid);
    service.close().await?;
    writer.close().await?;
    Ok(())
}
