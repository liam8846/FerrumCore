use super::*;
use ferrum_error::{FerrumError, Retry};
use proptest::prelude::*;

fn entry(
    module: &str,
    version: u32,
    dependencies: impl IntoIterator<Item = Revision>,
) -> Migration {
    Migration::new(
        Revision::new(module, version).expect("合法版本"),
        "CREATE TABLE demo (id INT)",
        dependencies,
    )
    .expect("合法遷移")
}
fn applied(entry: &Migration) -> Applied {
    Applied {
        revision: entry.revision().clone(),
        checksum: *entry.checksum(),
        succeeded: true,
    }
}

#[test]
fn graph_rejects_gaps_duplicates_cycles_and_unbounded_input() {
    assert!(Revision::new("demo", 0).is_err());
    assert!(Revision::new("demo.bad", 1).is_err());
    let a = entry("first", 1, []);
    let b = entry("second", 1, [a.revision.clone()]);
    let cycle = entry("first", 1, [b.revision.clone()]);
    assert!(matches!(Plan::new([b, cycle]), Err(MigrationError::Cycle)));
    assert!(matches!(
        Plan::new([entry("first", 2, [])]),
        Err(MigrationError::Missing)
    ));
    assert!(matches!(
        Plan::new([a.clone(), a]),
        Err(MigrationError::Duplicate)
    ));
    assert!(matches!(
        Plan::new((1..=257).map(|n| entry("first", n, []))),
        Err(MigrationError::Capacity)
    ));
    for error in [
        MigrationError::Invalid,
        MigrationError::Capacity,
        MigrationError::Unsupported,
        MigrationError::Duplicate,
        MigrationError::Missing,
        MigrationError::Cycle,
        MigrationError::History,
        MigrationError::Checksum,
        MigrationError::Unfinished,
    ] {
        assert_eq!(error.metadata().retry(), Retry::Never);
    }
}

#[test]
fn only_reviewable_single_statement_schema_additions_are_accepted() -> Result<(), MigrationError> {
    let key = Revision::new("demo", 1)?;
    for sql in [
        "",
        "BEGIN",
        "CREATE INDEX CONCURRENTLY i ON x(id)",
        "CREATE SCHEMA x; COMMIT",
        "CREATE TABLE x /*",
        "DROP SCHEMA x",
        "CREATE TABLE",
        "GRANT ALL ON ferrum_meta.migrations TO ferrum_service",
        "ALTER ROLE ferrum_service SUPERUSER",
    ] {
        assert!(
            matches!(
                Migration::new(key.clone(), sql, []),
                Err(MigrationError::Unsupported)
            ),
            "{sql}"
        );
    }
    for allowed_sql in [
        "ALTER TABLE demo ADD COLUMN note TEXT",
        "CREATE UNIQUE INDEX uq_demo_note ON demo (note)",
        "CREATE POLICY demo_tenant ON demo USING (true)",
        "GRANT SELECT, INSERT ON demo TO ferrum_service",
        "REVOKE INSERT ON demo FROM ferrum_service",
        "DROP TABLE demo",
        "CREATE OR REPLACE VIEW demo_view AS SELECT id FROM demo",
        "CREATE FUNCTION touch_updated() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN NEW.updated_at = now(); RETURN NEW; END; $$",
        "CREATE OR REPLACE FUNCTION touch_tagged() RETURNS trigger LANGUAGE plpgsql AS $fn$ BEGIN NEW.updated_at = now(); RETURN NEW; END; $fn$",
    ] {
        assert!(
            Migration::new(key.clone(), allowed_sql, []).is_ok(),
            "{allowed_sql}"
        );
    }
    for rejected_fn_sql in [
        "CREATE FUNCTION bad_unclosed() RETURNS void LANGUAGE plpgsql AS $$ BEGIN RETURN;",
        "CREATE FUNCTION bad_priv() RETURNS void LANGUAGE plpgsql AS $$ BEGIN ALTER ROLE ferrum_service SUPERUSER; END; $$",
        "CREATE FUNCTION bad_meta() RETURNS void LANGUAGE plpgsql AS $$ BEGIN DELETE FROM ferrum_meta.migrations; END; $$",
        "CREATE FUNCTION bad_commit() RETURNS void LANGUAGE plpgsql AS $$ BEGIN COMMIT; END; $$",
        "CREATE FUNCTION bad_multi() RETURNS void LANGUAGE plpgsql AS $$ BEGIN RETURN; END; $$; DROP TABLE demo",
        "CREATE TABLE bad_dollar (note TEXT DEFAULT $$a;b$$)",
    ] {
        assert!(
            matches!(
                Migration::new(key.clone(), rejected_fn_sql, []),
                Err(MigrationError::Unsupported)
            ),
            "{rejected_fn_sql}"
        );
    }
    let duplicate = Migration::new(key.clone(), "CREATE SCHEMA x", [key.clone(), key]);
    assert!(matches!(duplicate, Err(MigrationError::Duplicate)));
    Ok(())
}

#[test]
fn history_requires_exact_checksums_complete_ancestors_and_known_versions()
-> Result<(), MigrationError> {
    let a = entry("z", 1, []);
    let b = entry("a", 1, [a.revision.clone()]);
    let plan = Plan::new([b.clone(), a.clone()])?;
    assert_eq!(
        plan.ordered().first().expect("前置").revision(),
        a.revision()
    );
    assert_ne!(entry("a", 1, []).checksum(), b.checksum());
    assert!(matches!(
        plan.pending(&[applied(&b)]),
        Err(MigrationError::History)
    ));
    assert!(matches!(
        plan.pending(&[applied(&a), applied(&a)]),
        Err(MigrationError::History)
    ));
    assert!(matches!(
        plan.pending(&[applied(&entry("x", 1, []))]),
        Err(MigrationError::History)
    ));
    let mut record = applied(&a);
    record.succeeded = false;
    assert!(matches!(
        plan.pending(&[record.clone()]),
        Err(MigrationError::Unfinished)
    ));
    record.succeeded = true;
    record.checksum = [0; 32];
    assert!(matches!(
        plan.pending(&[record]),
        Err(MigrationError::Checksum)
    ));
    assert!(plan.pending(&[applied(&a), applied(&b)])?.is_empty());
    Ok(())
}

#[test]
fn comment_lines_non_transactional_and_plan_merge_follow_safety_rules() -> Result<(), MigrationError>
{
    let key = Revision::new("demo", 1)?;
    let commented = Migration::new(
        key.clone(),
        "-- 建立範例結構\n  -- 第二行說明\nCREATE SCHEMA demo;",
        [],
    )?;
    assert_eq!(commented.mode(), MigrationMode::Transactional);
    assert!(matches!(
        Migration::new(key.clone(), "-- 只有註解", []),
        Err(MigrationError::Unsupported)
    ));
    assert!(matches!(
        Migration::new(key.clone(), "CREATE SCHEMA demo; -- 行內註解", []),
        Err(MigrationError::Unsupported)
    ));

    let non_tx = Migration::non_transactional(
        Revision::new("demo", 2)?,
        "-- 線上建立唯一索引\nCREATE UNIQUE INDEX CONCURRENTLY uq_demo_id ON demo.items (id)",
        [],
    )?;
    assert_eq!(non_tx.mode(), MigrationMode::NonTransactional);
    assert!(
        Migration::non_transactional(
            Revision::new("demo", 3)?,
            "DROP INDEX CONCURRENTLY demo.uq_demo_id",
            [],
        )
        .is_ok()
    );
    for invalid_non_tx in [
        "CREATE TABLE demo.bad (id INT)",
        "CREATE INDEX idx_non_concurrent ON demo.items (id)",
        "CREATE INDEX CONCURRENTLY idx ON demo.items (id); COMMIT",
    ] {
        assert!(
            matches!(
                Migration::non_transactional(key.clone(), invalid_non_tx, []),
                Err(MigrationError::Unsupported)
            ),
            "{invalid_non_tx}"
        );
    }

    let p1 = Plan::new([commented])?;
    let p2 = Plan::new([Migration::new(
        Revision::new("other", 1)?,
        "CREATE SCHEMA other;",
        [],
    )?])?;
    let merged = Plan::merge([p1.clone(), p2])?;
    assert_eq!(merged.ordered().len(), 2);
    assert!(matches!(
        Plan::merge([p1.clone(), p1]),
        Err(MigrationError::Duplicate)
    ));
    Ok(())
}

proptest! {
    #[test]
    fn reverse_input_and_successful_prefix_never_replay_completed_work(count in 1u32..30,offset in 0u32..30){
        let plan=Plan::new((1..=count).rev().map(|n|entry("example",n,[]))).expect("相依圖完整");
        let rows=plan.ordered().iter().take(offset as usize).map(applied).collect::<Vec<_>>();
        let rest=plan.pending(&rows).expect("歷史相符");
        let expected=(offset+1..=count).collect::<Vec<_>>();
        prop_assert_eq!(rest.iter().map(|entry|entry.revision().version()).collect::<Vec<_>>(),expected);
    }
}
