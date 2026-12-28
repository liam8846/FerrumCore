use super::*;
use std::time::Duration;

pub(super) async fn parallel_cleanup(
    fixture: &Fixture<'_>,
    first: &PostgresStore<'_>,
    second: &PostgresStore<'_>,
) -> Result {
    let mut admin = fixture.admin().await?;
    let mut observer = fixture.admin().await?;
    sqlx::query("INSERT INTO ferrum_auth.operations(id,expires) SELECT decode(lpad(to_hex(i),32,'0'),'hex'),now() FROM generate_series(1,130) i")
        .execute(&mut admin).await?;
    sqlx::query("BEGIN").execute(&mut admin).await?;
    let pid = sqlx::query_scalar::<_, i32>("SELECT pg_backend_pid()")
        .fetch_one(&mut admin)
        .await?;
    sqlx::query("LOCK TABLE ferrum_auth.operations IN ACCESS EXCLUSIVE MODE")
        .execute(&mut admin)
        .await?;
    let contend = async {
        wait_for_blocker(&mut observer, pid).await?;
        let start = Instant::now();
        let skipped = second.cleanup(until()).await;
        let elapsed = start.elapsed();
        sqlx::query("ROLLBACK").execute(&mut admin).await?;
        assert_eq!(skipped?, 0);
        eprintln!(
            "PostgreSQL {} cleanup skipped={elapsed:?}",
            fixture.cluster.version
        );
        Ok::<_, Box<dyn std::error::Error>>(())
    };
    let (deleted, skipped) = tokio::join!(first.cleanup(until()), contend);
    skipped?;
    assert_eq!(deleted?, 128);
    assert_eq!(second.cleanup(until()).await?, 2);
    assert_eq!(first.cleanup(until()).await?, 0);
    Ok(())
}

pub(super) async fn timestamps(
    fixture: &Fixture<'_>,
    store: &PostgresStore<'_>,
    owner: AccountVersion,
) -> Result {
    let key = digest(78);
    let mut admin = fixture.admin().await?;
    let initial = store
        .finish(owner, LoginDecision::Issue(key.clone()), until())
        .await?;
    assert_eq!(
        store.validate(&key, until()).await?.last_used,
        initial.created
    );
    for seconds in [60_i64, 30] {
        let stored = sqlx::query_scalar::<_, i64>(
            "UPDATE ferrum_auth.sessions SET created=created-60000000,
             last_used=(extract(epoch FROM clock_timestamp())*1000000)::bigint-$2
             WHERE digest=$1 RETURNING last_used",
        )
        .bind(key.0.as_slice())
        .bind(seconds * 1_000_000)
        .fetch_one(&mut admin)
        .await?;
        let previous = std::time::UNIX_EPOCH + Duration::from_micros(stored.try_into()?);
        let validated = store.validate(&key, until()).await?;
        assert_eq!(validated.last_used == previous, seconds < 60);
        assert_eq!(
            store.validate(&key, until()).await?.last_used,
            validated.last_used
        );
    }
    let rotated = store.rotate(&key, digest(79), until()).await?;
    assert!(rotated.last_used > initial.created);
    assert_eq!(
        store.validate(&digest(79), until()).await?.last_used,
        rotated.last_used
    );
    store.revoke(&digest(79), until()).await?;
    Ok(())
}

async fn wait_for_blocker(admin: &mut sqlx::PgConnection, blocker: i32) -> Result<i32> {
    let pid = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let waiting = sqlx::query_scalar::<_, i32>(
                "SELECT pid FROM pg_stat_activity WHERE datname=current_database()
                 AND $1=ANY(pg_blocking_pids(pid))",
            )
            .bind(blocker)
            .fetch_optional(&mut *admin)
            .await?;
            if let Some(pid) = waiting {
                return Ok::<_, sqlx::Error>(pid);
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await??;
    Ok(pid)
}

pub(super) async fn measure(
    fixture: &Fixture<'_>,
    a: &PostgresStore<'_>,
    b: &PostgresStore<'_>,
    owner: AccountVersion,
) -> Result {
    let first = digest(76);
    let second = digest(77);
    for key in [&first, &second] {
        a.finish(owner, LoginDecision::Issue(key.clone()), until())
            .await?;
    }
    let mut normal = Vec::new();
    let mut contended = Vec::new();
    let rounds = if cfg!(debug_assertions) { 1 } else { 100 };
    let window = crate::meter::Window::start(std::process::id()).await?;
    for _ in 0..rounds {
        let (baseline, elapsed) = compare(fixture, a, b).await?;
        normal.push(baseline);
        contended.push(elapsed);
    }
    window
        .finish("validate", normal.len() + contended.len())
        .await?;
    if rounds >= 100 {
        super::super::report("validate.baseline", normal);
        super::super::report("validate.same_account_hold_50ms", contended);
    }
    a.revoke_all(&first, until()).await?;
    Ok(())
}

async fn compare(
    fixture: &Fixture<'_>,
    a: &PostgresStore<'_>,
    b: &PostgresStore<'_>,
) -> Result<(Duration, Duration)> {
    let first = digest(76);
    let second = digest(77);
    let start = Instant::now();
    b.validate(&second, until()).await?;
    let baseline = start.elapsed();
    let mut lock = fixture.admin().await?;
    let mut observer = fixture.admin().await?;
    sqlx::query("BEGIN").execute(&mut lock).await?;
    let pid = sqlx::query_scalar::<_, i32>(
        "SELECT pg_backend_pid() FROM ferrum_auth.sessions WHERE digest=$1 FOR UPDATE",
    )
    .bind(first.0.as_slice())
    .fetch_one(&mut lock)
    .await?;
    let contention = async {
        let holder = wait_for_blocker(&mut observer, pid).await?;
        let release = async {
            wait_for_blocker(&mut observer, holder).await?;
            tokio::time::sleep(Duration::from_millis(50)).await;
            sqlx::query("ROLLBACK").execute(&mut lock).await?;
            Ok::<_, Box<dyn std::error::Error>>(())
        };
        let start = Instant::now();
        let (result, released) = tokio::join!(b.validate(&second, until()), release);
        released?;
        result?;
        let elapsed = start.elapsed();
        if cfg!(debug_assertions) {
            eprintln!(
                "PostgreSQL {} validate baseline={baseline:?} same_account_wait={elapsed:?} hold=50ms",
                fixture.cluster.version
            );
        }
        Ok::<_, Box<dyn std::error::Error>>(elapsed)
    };
    let (result, measured) = tokio::join!(a.validate(&first, until()), contention);
    let elapsed = measured?;
    result?;
    Ok((baseline, elapsed))
}
