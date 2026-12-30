use super::{
    Result,
    fixture::{Fixture, deadline},
};
use ferrum_db::Failure;
use ferrum_db_postgres::Role;
use ferrum_migration::Plan;
use ferrum_module_auth::{
    AccountChange, AccountStore, AccountVersion, AuthError, LoginDecision, LoginName, OperationId,
    PasswordRecord, PostgresStore, SessionDigest, SessionStore,
};
use secrecy::SecretString;
use std::time::Instant;

mod activity;
mod revocation;

fn until() -> Instant {
    deadline().into_std()
}

fn digest(value: u8) -> SessionDigest {
    SessionDigest([value; 32])
}

fn record() -> Result<PasswordRecord> {
    Ok(PasswordRecord::try_from(SecretString::from(
        "fixture-record",
    ))?)
}

async fn prepare(fixture: &Fixture<'_>) -> Result<Plan> {
    let writer = fixture.connect(Role::Migrator).await?;
    let example = ferrum_module_example::migrations()?;
    writer.migrate(&example).await?;
    let plan = Plan::merge([example, ferrum_module_auth::migrations()?])?;
    assert_eq!(writer.migrate(&plan).await?, 18);
    assert_eq!(writer.migrate(&plan).await?, 0);
    let name: LoginName = "Demo.User".parse()?;
    assert!(matches!(
        PostgresStore::new(&writer)
            .credentials(&name, until())
            .await,
        Err(AuthError::Unavailable)
    ));
    writer.close().await?;
    Ok(plan)
}

pub(super) async fn contracts(fixture: &Fixture<'_>) -> Result {
    let name: LoginName = "Demo.User".parse()?;
    let plan = prepare(fixture).await?;
    let a = fixture.connect(Role::Service).await?;
    let b = fixture.connect(Role::Service).await?;
    roles(&a, &plan, fixture.cluster.version).await?;
    let first = PostgresStore::new(&a);
    let second = PostgresStore::new(&b);
    decoy_rejections(&first, &b).await?;
    first.run_cleanup(std::future::ready(())).await?;
    assert_eq!(
        first.cleanup(Instant::now()).await,
        Err(AuthError::ResultUnknown)
    );
    exercise(fixture, &first, &second, name).await?;
    let end = until();
    a.compatible_until(&plan, end).await?;
    a.close_until(end).await?;
    a.close().await?;
    b.close().await?;
    Ok(())
}

async fn decoy_rejections(store: &PostgresStore<'_>, db: &ferrum_db_postgres::Database) -> Result {
    let name: LoginName = "missing.user".parse()?;
    assert!(store.credentials(&name, until()).await?.is_none());
    for decision in [LoginDecision::Reject, LoginDecision::Issue(digest(91))] {
        let target = ferrum_module_auth::LoginTarget::Decoy(name.clone());
        assert!(matches!(
            store.finish_attempt(target, decision, until()).await,
            Err(AuthError::Denied)
        ));
    }
    let counts = db
        .query(deadline(), async |conn| {
            sqlx::query_as::<_, (i64, i64, i32)>(
                "SELECT count(*), sum(failures), max(failures) FROM ferrum_auth.login_decoys",
            )
            .fetch_one(conn)
            .await
        })
        .await?;
    assert_eq!(counts, (16, 2, 2));
    Ok(())
}

async fn roles(a: &ferrum_db_postgres::Database, plan: &Plan, version: i32) -> Result {
    a.compatible(plan).await?;
    let bounded = a.query(deadline(), async |conn| {
        sqlx::query_scalar::<_, bool>(
            "SELECT current_setting('statement_timeout') <> '0' AND
             CASE WHEN $1 >= 170000 THEN current_setting('transaction_timeout')=current_setting('statement_timeout')
             ELSE current_setting('transaction_timeout',true) IS NULL END",
        ).bind(version).fetch_one(conn).await
    }).await?;
    assert!(bounded);
    assert_eq!(a.migrate(plan).await, Err(Failure::Denied.into()));
    for sql in [
        "DELETE FROM ferrum_auth.accounts",
        "DELETE FROM ferrum_auth.login_decoys",
        "UPDATE ferrum_auth.sessions SET created=1",
        "CREATE TABLE ferrum_auth.denied (id int)",
    ] {
        let result = a
            .query(deadline(), async |conn| {
                sqlx::query(sql).execute(conn).await.map(|_| ())
            })
            .await;
        assert_eq!(result, Err(Failure::Denied.into()));
    }
    Ok(())
}

async fn exercise(
    fixture: &Fixture<'_>,
    first: &PostgresStore<'_>,
    second: &PostgresStore<'_>,
    name: LoginName,
) -> Result {
    let id = first.create(name.clone(), record()?, until()).await?;
    assert!(matches!(
        second
            .create("demo.user".parse()?, record()?, until())
            .await,
        Err(AuthError::Conflict)
    ));
    cleanup_permissions(fixture, first).await?;
    activity::parallel_cleanup(fixture, first, second).await?;
    let owner = account(first, &name).await?;
    assert!(id == owner.account);
    failure_window(fixture, first, second, owner, &name).await?;
    rotate(first, second, owner).await?;
    expiry(fixture, first, owner).await?;
    activity::timestamps(fixture, first, owner).await?;
    activity::measure(fixture, first, second, owner).await?;
    unknown(fixture, first, second, owner).await?;
    revocation::race(first, second, owner).await?;
    revocation::retired(fixture, first, second, owner).await?;
    revocation::rotation_capacity(fixture, first, owner).await?;
    changes(first, second, owner, &name).await?;
    Ok(())
}

async fn cleanup_permissions(fixture: &Fixture<'_>, store: &PostgresStore<'_>) -> Result {
    let mut admin = fixture.admin().await?;
    sqlx::query("REVOKE DELETE ON ferrum_auth.operations FROM ferrum_service")
        .execute(&mut admin)
        .await?;
    let outcome = store.cleanup(until()).await;
    sqlx::query("GRANT DELETE ON ferrum_auth.operations TO ferrum_service")
        .execute(&mut admin)
        .await?;
    assert_eq!(outcome, Err(AuthError::Configuration));
    Ok(())
}

async fn account(store: &PostgresStore<'_>, name: &LoginName) -> Result<AccountVersion> {
    Ok(store
        .credentials(name, until())
        .await?
        .ok_or("缺少帳號")?
        .version)
}

async fn reject_five(a: &PostgresStore<'_>, b: &PostgresStore<'_>, owner: AccountVersion) {
    let reject = async |store: &PostgresStore<'_>| {
        assert!(matches!(
            store.finish(owner, LoginDecision::Reject, until()).await,
            Err(AuthError::Denied)
        ));
    };
    tokio::join!(reject(a), reject(b), reject(a), reject(b), reject(a));
}

async fn failure_window(
    fixture: &Fixture<'_>,
    a: &PostgresStore<'_>,
    b: &PostgresStore<'_>,
    owner: AccountVersion,
    name: &LoginName,
) -> Result {
    a.finish(owner, LoginDecision::Issue(digest(0)), until())
        .await?;
    reject_five(a, b, owner).await;
    assert!(b.credentials(name, until()).await?.is_some());
    let mut admin = fixture.admin().await?;
    check_cooling(&mut admin, a, owner, name).await?;
    let session = a
        .finish(owner, LoginDecision::Issue(digest(4)), until())
        .await?;
    assert!(session.owner == owner);
    assert_eq!(read_window(&mut admin, name).await?, (0, None));
    failure_race(a, b, owner).await?;
    let raced = read_window(&mut admin, name).await?;
    assert!(raced.0 <= 1);
    assert!(raced.1.is_none());
    a.revoke_all(&digest(5), until()).await?;
    assert_eq!(a.cleanup(until()).await?, 3);
    Ok(())
}

async fn read_window(
    conn: &mut sqlx::PgConnection,
    name: &LoginName,
) -> Result<(i32, Option<i64>)> {
    Ok(
        sqlx::query_as("SELECT failures,blocked_until FROM ferrum_auth.accounts WHERE login=$1")
            .bind(name.as_str())
            .fetch_one(conn)
            .await?,
    )
}

async fn check_cooling(
    admin: &mut sqlx::PgConnection,
    a: &PostgresStore<'_>,
    owner: AccountVersion,
    name: &LoginName,
) -> Result {
    let cooling = read_window(admin, name).await?;
    assert_eq!(cooling.0, 5);
    assert!(cooling.1.is_some());
    assert!(matches!(
        a.finish(owner, LoginDecision::Reject, until()).await,
        Err(AuthError::Denied)
    ));
    assert_eq!(read_window(admin, name).await?, cooling);
    assert!(matches!(
        a.finish(owner, LoginDecision::Issue(digest(0)), until())
            .await,
        Err(AuthError::Conflict)
    ));
    assert_eq!(read_window(admin, name).await?, cooling);
    Ok(())
}

async fn failure_race(
    a: &PostgresStore<'_>,
    b: &PostgresStore<'_>,
    owner: AccountVersion,
) -> Result {
    reject_five(a, b, owner).await;
    let (issued, rejected) = tokio::join!(
        a.finish(owner, LoginDecision::Issue(digest(5)), until()),
        b.finish(owner, LoginDecision::Reject, until())
    );
    assert!(issued?.owner == owner);
    assert!(matches!(rejected, Err(AuthError::Denied)));
    Ok(())
}

async fn rotate(a: &PostgresStore<'_>, b: &PostgresStore<'_>, owner: AccountVersion) -> Result {
    let op = OperationId::generate()?;
    let original = a
        .tracked(op)
        .finish(owner, LoginDecision::Issue(digest(1)), until())
        .await?;
    assert!(b.committed(op, until()).await?);
    assert_eq!(
        b.tracked(op).revoke(&digest(1), until()).await,
        Err(AuthError::Conflict)
    );
    let old = digest(1);
    let (left, right) = tokio::join!(
        a.rotate(&old, digest(2), until()),
        b.rotate(&old, digest(3), until())
    );
    let (next, key) = match (left, right) {
        (Ok(next), Err(AuthError::Denied)) => (next, digest(2)),
        (Err(AuthError::Denied), Ok(next)) => (next, digest(3)),
        _ => return Err("輪替必須僅成功一次".into()),
    };
    assert!(next.id == original.id && next.created == original.created);
    assert_eq!(next.generation.get(), 2);
    assert!(matches!(
        b.validate(&old, until()).await,
        Err(AuthError::Denied)
    ));
    assert!(a.validate(&key, until()).await? == next);
    b.revoke(&key, until()).await?;
    a.revoke(&key, until()).await?;
    assert!(matches!(
        a.validate(&key, until()).await,
        Err(AuthError::Denied)
    ));
    Ok(())
}

async fn expiry(fixture: &Fixture<'_>, store: &PostgresStore<'_>, owner: AccountVersion) -> Result {
    for key in 10..16 {
        store
            .finish(owner, LoginDecision::Issue(digest(key)), until())
            .await?;
    }
    assert!(matches!(
        store.validate(&digest(10), until()).await,
        Err(AuthError::Denied)
    ));
    let mut admin = fixture.admin().await?;
    sqlx::query("UPDATE ferrum_auth.sessions SET created=created-43200000000 WHERE digest=$1")
        .bind(digest(11).0.as_slice())
        .execute(&mut admin)
        .await?;
    sqlx::query("UPDATE ferrum_auth.sessions SET created=created-1800000000,last_used=last_used-1800000000 WHERE digest=$1")
        .bind(digest(12).0.as_slice()).execute(&mut admin).await?;
    for key in [11, 12] {
        revocation::noop(store, key).await?;
        assert!(matches!(
            store.validate(&digest(key), until()).await,
            Err(AuthError::Denied)
        ));
    }
    sqlx::query("INSERT INTO ferrum_auth.operations(id,expires) SELECT decode(lpad(to_hex(i),32,'0'),'hex'),now() FROM generate_series(1,130) i")
        .execute(&mut admin).await?;
    assert_eq!(store.cleanup(until()).await?, 132);
    assert_eq!(store.cleanup(until()).await?, 2);
    final_fraction(&mut admin, store).await?;
    store.revoke_all(&digest(15), until()).await?;
    assert!(matches!(
        store.validate(&digest(14), until()).await,
        Err(AuthError::Denied)
    ));
    Ok(())
}

async fn final_fraction(admin: &mut sqlx::PgConnection, store: &PostgresStore<'_>) -> Result {
    sqlx::query(
        "UPDATE ferrum_auth.sessions
        SET created=(extract(epoch FROM clock_timestamp())*1000000)::bigint-43199100000
        WHERE digest=$1",
    )
    .bind(digest(13).0.as_slice())
    .execute(&mut *admin)
    .await?;
    let op = OperationId::generate()?;
    assert!(matches!(
        store
            .tracked(op)
            .rotate(&digest(13), digest(16), until())
            .await,
        Err(AuthError::Denied)
    ));
    assert!(!store.committed(op, until()).await?);
    let unchanged: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM ferrum_auth.sessions
        WHERE digest=$1 AND generation=1 AND revoked IS NULL)
        AND NOT EXISTS(SELECT FROM ferrum_auth.retired_tokens WHERE digest=$1)",
    )
    .bind(digest(13).0.as_slice())
    .fetch_one(admin)
    .await?;
    assert!(unchanged);
    Ok(())
}

async fn unknown(
    fixture: &Fixture<'_>,
    a: &PostgresStore<'_>,
    b: &PostgresStore<'_>,
    owner: AccountVersion,
) -> Result {
    let mut admin = fixture.admin().await?;
    disconnect_at_commit(&mut admin).await?;
    let op = OperationId::generate()?;
    let result = a
        .tracked(op)
        .finish(owner, LoginDecision::Issue(digest(20)), until())
        .await;
    assert!(matches!(result, Err(AuthError::ResultUnknown)));
    assert!(!b.committed(op, until()).await?);
    assert!(matches!(
        b.validate(&digest(20), until()).await,
        Err(AuthError::Denied)
    ));
    sqlx::query("DROP TRIGGER terminate_at_commit ON ferrum_auth.operations")
        .execute(&mut admin)
        .await?;
    Ok(())
}

pub(super) async fn disconnect_at_commit(admin: &mut sqlx::PgConnection) -> Result {
    sqlx::query(
        "CREATE FUNCTION ferrum_auth.disconnect_test() RETURNS trigger LANGUAGE plpgsql AS
        $$ BEGIN PERFORM pg_terminate_backend(pg_backend_pid()); RETURN NEW; END; $$",
    )
    .execute(&mut *admin)
    .await?;
    sqlx::query(
        "CREATE CONSTRAINT TRIGGER terminate_at_commit AFTER INSERT ON ferrum_auth.operations
        DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION ferrum_auth.disconnect_test()",
    )
    .execute(&mut *admin)
    .await?;
    Ok(())
}

async fn changes(
    a: &PostgresStore<'_>,
    b: &PostgresStore<'_>,
    owner: AccountVersion,
    name: &LoginName,
) -> Result {
    a.finish(owner, LoginDecision::Issue(digest(30)), until())
        .await?;
    assert!(a.permissions(owner, until()).await?.is_empty());
    b.replace_permissions(owner, &["report.read".parse()?], until())
        .await?;
    assert!(matches!(
        a.validate(&digest(30), until()).await,
        Err(AuthError::Denied)
    ));
    assert!(matches!(
        a.permissions(owner, until()).await,
        Err(AuthError::Denied)
    ));
    let updated = account(b, name).await?;
    let permissions = a.permissions(updated, until()).await?;
    assert_eq!(permissions.first().map(|p| p.as_str()), Some("report.read"));
    password_and_disable(a, b, updated, name).await
}

async fn password_and_disable(
    a: &PostgresStore<'_>,
    b: &PostgresStore<'_>,
    updated: AccountVersion,
    name: &LoginName,
) -> Result {
    a.finish(updated, LoginDecision::Issue(digest(31)), until())
        .await?;
    b.change(updated, AccountChange::Password(record()?), until())
        .await?;
    assert!(matches!(
        a.validate(&digest(31), until()).await,
        Err(AuthError::Denied)
    ));
    assert!(matches!(
        a.finish(updated, LoginDecision::Issue(digest(32)), until())
            .await,
        Err(AuthError::Denied)
    ));
    let latest = account(a, name).await?;
    a.finish(latest, LoginDecision::Issue(digest(33)), until())
        .await?;
    b.change(latest, AccountChange::Disable, until()).await?;
    assert!(a.credentials(name, until()).await?.is_none());
    assert!(matches!(
        a.validate(&digest(33), until()).await,
        Err(AuthError::Denied)
    ));
    Ok(())
}
