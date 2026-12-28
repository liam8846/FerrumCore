use super::{
    Instant, NonZeroU64, PgConnection, PostgresStore, clock, number, positive, query, time, version,
};
use crate::{AccountVersion, AuthError, Session, SessionDigest, SessionId, SessionStore};

use crate::session::{RETIRED_LIMIT, REVOCATION_WINDOW};

async fn ensure_fresh(conn: &mut PgConnection, digest: &SessionDigest) -> Result<(), AuthError> {
    if sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT FROM ferrum_auth.retired_tokens WHERE digest=$1) AS "used!""#,
        digest.0.as_slice()
    )
    .fetch_one(conn)
    .await
    .map_err(query)?
    {
        return Err(AuthError::Conflict);
    }
    Ok(())
}

async fn retire(
    conn: &mut PgConnection,
    session: Session,
    digest: &SessionDigest,
) -> Result<(), AuthError> {
    let slot = i16::try_from(session.generation.get() % u64::from(RETIRED_LIMIT))
        .map_err(|_| AuthError::Configuration)?;
    let seconds =
        i32::try_from(REVOCATION_WINDOW.as_secs()).map_err(|_| AuthError::Configuration)?;
    let result = sqlx::query!(
        "INSERT INTO ferrum_auth.retired_tokens(session_id, slot, digest, expires)
         VALUES ($1,$2,$3,statement_timestamp() + $4::int * interval '1 second')
         ON CONFLICT (session_id,slot) DO UPDATE SET digest=excluded.digest,expires=excluded.expires
         WHERE ferrum_auth.retired_tokens.expires <= statement_timestamp()",
        number(session.id.0)?,
        slot,
        digest.0.as_slice(),
        seconds
    )
    .execute(conn)
    .await
    .map_err(query)?;
    if result.rows_affected() == 0 {
        return Err(AuthError::Busy);
    }
    Ok(())
}

pub(super) async fn issue(
    conn: &mut PgConnection,
    owner: AccountVersion,
    digest: SessionDigest,
    now: i64,
) -> Result<Session, AuthError> {
    ensure_fresh(conn, &digest).await?;
    let account = number(owner.account.0)?;
    let keep = i64::try_from(Session::MAX_ACTIVE - 1).map_err(|_| AuthError::Configuration)?;
    sqlx::query!("UPDATE ferrum_auth.sessions SET revoked=$2 WHERE id IN
        (SELECT id FROM ferrum_auth.sessions WHERE account_id=$1 AND revoked IS NULL AND cleanup_at>$2
         ORDER BY created DESC,id DESC OFFSET $3)",account,now,keep)
        .execute(&mut *conn).await.map_err(query)?;
    let id = sqlx::query_scalar!(
        "INSERT INTO ferrum_auth.sessions(account_id,revision,digest,created,last_used)
        VALUES ($1,$2,$3,$4,$4) RETURNING id",
        account,
        number(owner.revision)?,
        digest.0.as_slice(),
        now
    )
    .fetch_one(conn)
    .await
    .map_err(query)?;
    Ok(Session {
        id: SessionId(positive(id)?),
        owner,
        generation: NonZeroU64::MIN,
        created: time(now)?,
        last_used: time(now)?,
    })
}

async fn owner_lock(
    conn: &mut PgConnection,
    digest: &SessionDigest,
) -> Result<Option<AccountVersion>, AuthError> {
    sqlx::query!(
        "SELECT id,revision FROM ferrum_auth.accounts WHERE NOT disabled AND id=
        (SELECT account_id FROM ferrum_auth.sessions WHERE digest=$1) FOR UPDATE",
        digest.0.as_slice()
    )
    .fetch_optional(conn)
    .await
    .map_err(query)?
    .map(|a| version(a.id, a.revision))
    .transpose()
}

async fn current(
    conn: &mut PgConnection,
    digest: &SessionDigest,
) -> Result<(Session, i64), AuthError> {
    let owner = owner_lock(conn, digest).await?.ok_or(AuthError::Denied)?;
    let row = sqlx::query!(
        "SELECT id,generation,created,last_used,expires FROM ferrum_auth.sessions
        WHERE digest=$1 AND account_id=$2 AND revision=$3 AND revoked IS NULL FOR UPDATE",
        digest.0.as_slice(),
        number(owner.account.0)?,
        number(owner.revision)?
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(query)?
    .ok_or(AuthError::Denied)?;
    let now = clock(conn).await?;
    let session = Session {
        id: SessionId(positive(row.id)?),
        owner,
        generation: positive(row.generation)?,
        created: time(row.created)?,
        last_used: time(row.last_used)?,
    };
    if !session.active(owner, time(now)?) || row.expires.is_none_or(|expiry| now >= expiry) {
        return Err(AuthError::Denied);
    }
    Ok((session, now))
}

pub(super) async fn revoke_all(conn: &mut PgConnection, account: i64) -> Result<(), AuthError> {
    sqlx::query!("UPDATE ferrum_auth.sessions SET revoked=(extract(epoch FROM clock_timestamp())*1000000)::bigint
        WHERE account_id=$1 AND revoked IS NULL",account).execute(conn).await.map_err(query)?;
    Ok(())
}

impl PostgresStore<'_> {
    pub(crate) async fn validate_observed(
        &self,
        digest: &SessionDigest,
        deadline: Instant,
        before_write: impl FnOnce() + Send,
    ) -> Result<Session, AuthError> {
        self.transaction(deadline, async move |conn| {
            let (mut session, now) = current(conn, digest).await?;
            let used = time(now)?;
            if session.activity_due(used) {
                before_write();
                sqlx::query!(
                    "UPDATE ferrum_auth.sessions SET last_used=$2 WHERE id=$1",
                    number(session.id.0)?,
                    now
                )
                .execute(conn)
                .await
                .map_err(query)?;
                session.last_used = used;
            }
            Ok(session)
        })
        .await
    }
}

impl SessionStore for PostgresStore<'_> {
    async fn validate(
        &self,
        digest: &SessionDigest,
        deadline: Instant,
    ) -> Result<Session, AuthError> {
        self.validate_observed(digest, deadline, || {}).await
    }

    async fn rotate(
        &self,
        old: &SessionDigest,
        new: SessionDigest,
        deadline: Instant,
    ) -> Result<Session, AuthError> {
        if old == &new {
            return Err(AuthError::Conflict);
        }
        self.mutate(deadline,async move |conn|{
            let (mut session,now)=current(conn,old).await?;
            session.cookie_age(time(now)?)?;
            ensure_fresh(conn, &new).await?;
            retire(conn, session, old).await?;
            let generation=sqlx::query_scalar!("UPDATE ferrum_auth.sessions SET digest=$1,generation=generation+1,last_used=$2
                WHERE id=$3 AND generation=$4 AND digest=$5 AND revoked IS NULL RETURNING generation",
                new.0.as_slice(),now,number(session.id.0)?,number(session.generation)?,old.0.as_slice())
                .fetch_optional(conn).await.map_err(query)?.ok_or(AuthError::Denied)?;
            session.generation=positive(generation)?;
            session.last_used=time(now)?;
            Ok(session)
        }).await
    }

    async fn revoke(&self, digest: &SessionDigest, deadline: Instant) -> Result<(), AuthError> {
        self.revoke_matching(digest, None, deadline).await
    }

    async fn revoke_all(&self, digest: &SessionDigest, deadline: Instant) -> Result<(), AuthError> {
        self.mutate(deadline, async |conn| {
            let (session, _) = current(conn, digest).await?;
            revoke_all(conn, number(session.owner.account.0)?).await
        })
        .await
    }
}

impl PostgresStore<'_> {
    pub(crate) async fn revoke_matching(
        &self,
        digest: &SessionDigest,
        authenticated_subject: Option<&str>,
        deadline: Instant,
    ) -> Result<(), AuthError> {
        self.transaction(deadline, async |conn| {
            let target = sqlx::query!(
                "SELECT s.id, a.id AS account, a.revision FROM ferrum_auth.accounts a
                 JOIN ferrum_auth.sessions s ON s.account_id=a.id
                 WHERE NOT a.disabled AND s.revision=a.revision AND s.revoked IS NULL
                   AND s.id=(SELECT id FROM ferrum_auth.sessions WHERE digest=$1
                       UNION SELECT session_id FROM ferrum_auth.retired_tokens
                       WHERE digest=$1 AND expires>statement_timestamp())
                 FOR UPDATE OF a",
                digest.0.as_slice()
            )
            .fetch_optional(&mut *conn)
            .await
            .map_err(query)?;
            let Some(row) = target else {
                return if authenticated_subject.is_some() {
                    Err(AuthError::Denied)
                } else {
                    Ok(())
                };
            };
            let now = clock(conn).await?;
            let changed = sqlx::query!(
                "UPDATE ferrum_auth.sessions SET revoked=$4
                 WHERE id=$1 AND account_id=$2 AND revision=$3 AND revoked IS NULL
                   AND last_used <= $4 AND cleanup_at > $4",
                row.id,
                row.account,
                row.revision,
                now
            )
            .execute(&mut *conn)
            .await
            .map_err(query)?
            .rows_affected();
            if let Some(subject) = authenticated_subject {
                if changed == 0 || row.account.to_string() != subject {
                    return Err(AuthError::Denied);
                }
                revoke_all(conn, row.account).await?;
            }
            if changed != 0 {
                self.record_operation(conn).await?;
            }
            Ok(())
        })
        .await
    }
}
