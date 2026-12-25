use super::{PgConnection, Result};

#[derive(PartialEq)]
struct Session {
    id: i64,
    generation: i64,
    digest: Vec<u8>,
}

pub(super) struct Snapshot {
    operations: i64,
    main: Vec<Session>,
    control: Vec<Session>,
}

async fn sessions(db: &mut PgConnection, login: &str) -> Result<Vec<Session>> {
    let rows = sqlx::query_as::<_, (i64,i64,Vec<u8>,bool)>(
        "SELECT s.id,s.generation,s.digest,s.revision=a.revision FROM ferrum_auth.sessions s
         JOIN ferrum_auth.accounts a ON a.id=s.account_id WHERE a.login=$1
         AND s.revoked IS NULL AND s.cleanup_at>(extract(epoch FROM clock_timestamp())*1000000)::bigint
         ORDER BY s.id"
    ).bind(login).fetch_all(db).await?;
    Ok(rows
        .into_iter()
        .map(|(id, generation, digest, current)| {
            assert!(current);
            Session {
                id,
                generation,
                digest,
            }
        })
        .collect())
}

pub(super) async fn read(db: &mut PgConnection) -> Result<Snapshot> {
    let (operations, active): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM ferrum_auth.operations),
                (SELECT count(*) FROM ferrum_auth.sessions WHERE revoked IS NULL
                 AND cleanup_at > (extract(epoch FROM clock_timestamp())*1000000)::bigint)",
    )
    .fetch_one(&mut *db)
    .await?;
    let main = sessions(db, "drill.user").await?;
    let control = sessions(db, "drill.control").await?;
    assert_eq!(control.len(), 1);
    assert_eq!(usize::try_from(active)?, main.len() + control.len());
    Ok(Snapshot {
        operations,
        main,
        control,
    })
}

pub(super) async fn check(db: &mut PgConnection, mut before: Snapshot, op: &str) -> Result {
    let mut after = read(db).await?;
    assert_eq!(after.operations, before.operations + 1);
    assert!(after.control == before.control);
    match op {
        "lost-login" => {
            assert!(before.main.is_empty());
            assert_eq!(after.main.pop().ok_or("缺少登入工作階段")?.generation, 1);
        }
        "lost-renew" => {
            let old = before.main.pop().ok_or("缺少原工作階段")?;
            let new = after.main.pop().ok_or("缺少輪替工作階段")?;
            assert_eq!((new.id, new.generation), (old.id, old.generation + 1));
            assert!(new.digest != old.digest);
        }
        "lost-logout" => revoked(db, before.main.pop().ok_or("缺少登出工作階段")?).await?,
        "lost-all" => {
            assert!(before.main.len() >= 2);
            for session in before.main.drain(..) {
                revoked(db, session).await?;
            }
        }
        _ => return Err("未知回應中斷情境".into()),
    }
    assert!(before.main == after.main);
    Ok(())
}

async fn revoked(db: &mut PgConnection, session: Session) -> Result {
    let live: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM ferrum_auth.sessions WHERE id=$1 AND revoked IS NULL)",
    )
    .bind(session.id)
    .fetch_one(db)
    .await?;
    assert!(!live);
    Ok(())
}
