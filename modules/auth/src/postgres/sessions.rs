use super::{
    Instant, NonZeroU64, PgConnection, PostgresStore, clock, number, positive, query, time, version,
};
use crate::{AccountVersion, AuthError, Session, SessionDigest, SessionId, SessionStore};

pub(super) async fn issue(
    conn: &mut PgConnection,
    owner: AccountVersion,
    digest: SessionDigest,
    now: i64,
) -> Result<Session, AuthError> {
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

impl SessionStore for PostgresStore<'_> {
    async fn validate(
        &self,
        digest: &SessionDigest,
        deadline: Instant,
    ) -> Result<Session, AuthError> {
        self.transaction(deadline, async |conn| {
            let (mut session, now) = current(conn, digest).await?;
            let used = time(now)?;
            if used
                .duration_since(session.last_used)
                .is_ok_and(|age| age.as_secs() >= 60)
            {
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
        self.mutate(deadline,async |conn|{
            if let Some(owner)=owner_lock(conn,digest).await?{
                sqlx::query!("UPDATE ferrum_auth.sessions SET revoked=(extract(epoch FROM clock_timestamp())*1000000)::bigint
                    WHERE digest=$1 AND account_id=$2 AND revoked IS NULL",digest.0.as_slice(),number(owner.account.0)?)
                    .execute(conn).await.map_err(query)?;
            }
            Ok(())
        }).await
    }

    async fn revoke_all(&self, digest: &SessionDigest, deadline: Instant) -> Result<(), AuthError> {
        self.mutate(deadline, async |conn| {
            let (session, _) = current(conn, digest).await?;
            revoke_all(conn, number(session.owner.account.0)?).await
        })
        .await
    }
}
