use ferrum_kernel::MAX_PRINCIPAL_SCOPES;
use secrecy::SecretString;
use std::hash::BuildHasher;

use super::{
    Instant, Permission, PgConnection, PostgresStore, UNIX_EPOCH, clock, number, positive, query,
    time, version,
};
use crate::{
    AccountChange, AccountId, AccountStore, AccountVersion, AuthError, Credentials, FailureWindow,
    LoginDecision, LoginName, LoginTarget, PasswordRecord, Session,
};

const LOGIN_DECOYS: u64 = 16;

enum FinalizeTarget {
    Account(AccountVersion),
    Decoy(i16),
}

impl FinalizeTarget {
    fn account(&self) -> Option<AccountVersion> {
        match self {
            Self::Account(expected) => Some(*expected),
            Self::Decoy(_) => None,
        }
    }
}

impl AccountStore for PostgresStore<'_> {
    async fn create(
        &self,
        name: LoginName,
        record: PasswordRecord,
        deadline: Instant,
    ) -> Result<AccountId, AuthError> {
        self.mutate(deadline, async move |conn| {
            let id = sqlx::query_scalar!(
                "INSERT INTO ferrum_auth.accounts(login,phc) VALUES ($1,$2) RETURNING id",
                name.as_str(),
                record.expose_secret()
            )
            .fetch_one(conn)
            .await
            .map_err(query)?;
            Ok(AccountId(positive(id)?))
        })
        .await
    }

    async fn credentials(
        &self,
        name: &LoginName,
        deadline: Instant,
    ) -> Result<Option<Credentials>, AuthError> {
        self.transaction(deadline, async |conn| {
            let row = sqlx::query!(
                "SELECT id,revision,phc FROM ferrum_auth.accounts
                WHERE login=$1 AND NOT disabled",
                name.as_str()
            )
            .fetch_optional(conn)
            .await
            .map_err(query)?;
            row.map(|r| {
                Ok(Credentials {
                    version: version(r.id, r.revision)?,
                    record: PasswordRecord::try_from(SecretString::from(r.phc))?,
                })
            })
            .transpose()
        })
        .await
    }

    async fn change(
        &self,
        expected: AccountVersion,
        change: AccountChange,
        deadline: Instant,
    ) -> Result<(), AuthError> {
        self.mutate(deadline, async move |conn| {
            let phc = match &change {
                AccountChange::Password(record) => Some(record.expose_secret()),
                AccountChange::Disable => None,
            };
            let id = number(expected.account.0)?;
            sqlx::query_scalar!(
                "UPDATE ferrum_auth.accounts SET revision=revision+1,disabled=($3::text IS NULL),
                phc=coalesce($3,phc),started=NULL,failures=0,blocked_until=NULL
                WHERE id=$1 AND revision=$2 AND NOT disabled RETURNING id",
                id,
                number(expected.revision)?,
                phc
            )
            .fetch_optional(&mut *conn)
            .await
            .map_err(query)?
            .ok_or(AuthError::Denied)?;
            super::sessions::revoke_all(conn, id).await
        })
        .await
    }

    async fn finish(
        &self,
        expected: AccountVersion,
        decision: LoginDecision,
        deadline: Instant,
    ) -> Result<Session, AuthError> {
        finalize(self, LoginTarget::Account(expected), decision, deadline).await
    }

    async fn finish_attempt(
        &self,
        target: LoginTarget,
        decision: LoginDecision,
        deadline: Instant,
    ) -> Result<Session, AuthError> {
        finalize(self, target, decision, deadline).await
    }
}

async fn finalize(
    store: &PostgresStore<'_>,
    target: LoginTarget,
    decision: LoginDecision,
    deadline: Instant,
) -> Result<Session, AuthError> {
    let target = match target {
        LoginTarget::Account(expected) => FinalizeTarget::Account(expected),
        LoginTarget::Decoy(name) => FinalizeTarget::Decoy(decoy_bucket(store, &name)?),
    };
    store
        .mutate(deadline, async move |conn| {
            let mut window = lock(conn, &target).await?;
            let now = clock(conn).await?;

            let session = match (target.account(), decision) {
                (Some(expected), LoginDecision::Issue(digest)) => {
                    window = (None, 0, None);
                    Some(super::sessions::issue(conn, expected, digest, now).await?)
                }
                _ => {
                    window = record_failure(window, now)?;
                    None
                }
            };
            save(conn, &target, window).await?;
            Ok(session)
        })
        .await?
        .ok_or(AuthError::Denied)
}

fn decoy_bucket(store: &PostgresStore<'_>, name: &LoginName) -> Result<i16, AuthError> {
    let value = store.decoys.hash_one(name);
    i16::try_from(value % LOGIN_DECOYS).map_err(|_| AuthError::Configuration)
}

type StoredWindow = (Option<i64>, i32, Option<i64>);

fn record_failure(window: StoredWindow, now: i64) -> Result<StoredWindow, AuthError> {
    let (started, failures, blocked_until) = window;
    if blocked_until.is_some_and(|end| end > now) {
        return Ok(window);
    }
    let mut state = failure_window(started, failures, blocked_until)?;
    state.failed(time(now)?)?;
    window_values(state)
}

async fn lock(conn: &mut PgConnection, target: &FinalizeTarget) -> Result<StoredWindow, AuthError> {
    match target {
        FinalizeTarget::Account(expected) => lock_account(conn, *expected).await,
        FinalizeTarget::Decoy(bucket) => lock_decoy(conn, *bucket).await,
    }
}

async fn lock_account(
    conn: &mut PgConnection,
    expected: AccountVersion,
) -> Result<StoredWindow, AuthError> {
    let row = sqlx::query!(
        "SELECT started,failures,blocked_until FROM ferrum_auth.accounts
        WHERE id=$1 AND revision=$2 AND NOT disabled AND ($3 OR blocked_until IS NULL OR
        blocked_until <= (extract(epoch FROM clock_timestamp())*1000000)::bigint) FOR UPDATE",
        number(expected.account.0)?,
        number(expected.revision)?,
        true
    )
    .fetch_optional(conn)
    .await
    .map_err(query)?
    .ok_or(AuthError::Denied)?;
    Ok((row.started, row.failures, row.blocked_until))
}

async fn lock_decoy(conn: &mut PgConnection, bucket: i16) -> Result<StoredWindow, AuthError> {
    let (started, failures, blocked_until): (Option<i64>, i32, Option<i64>) = sqlx::query_as(
        "SELECT started,failures,blocked_until FROM ferrum_auth.login_decoys
        WHERE bucket=$1 FOR UPDATE",
    )
    .bind(bucket)
    .fetch_one(conn)
    .await
    .map_err(query)?;
    Ok((started, failures, blocked_until))
}

fn failure_window(
    started: Option<i64>,
    failures: i32,
    blocked_until: Option<i64>,
) -> Result<FailureWindow, AuthError> {
    Ok(FailureWindow {
        started: started.map(time).transpose()?,
        failures: failures.try_into().map_err(|_| AuthError::InvalidRecord)?,
        blocked_until: blocked_until.map(time).transpose()?,
    })
}

async fn save(
    conn: &mut PgConnection,
    target: &FinalizeTarget,
    window: StoredWindow,
) -> Result<(), AuthError> {
    match target {
        FinalizeTarget::Account(expected) => save_account(conn, expected.account, window).await,
        FinalizeTarget::Decoy(bucket) => save_decoy(conn, *bucket, window).await,
    }
}

async fn save_account(
    conn: &mut PgConnection,
    account: AccountId,
    window: StoredWindow,
) -> Result<(), AuthError> {
    let (started, failures, blocked_until) = window;
    sqlx::query!(
        "UPDATE ferrum_auth.accounts SET started=$2,failures=$3,blocked_until=$4 WHERE id=$1",
        number(account.0)?,
        started,
        failures,
        blocked_until
    )
    .execute(conn)
    .await
    .map_err(query)?;
    Ok(())
}

async fn save_decoy(
    conn: &mut PgConnection,
    bucket: i16,
    window: StoredWindow,
) -> Result<(), AuthError> {
    let (started, failures, blocked_until) = window;
    sqlx::query(
        "UPDATE ferrum_auth.login_decoys SET started=$2,failures=$3,blocked_until=$4
        WHERE bucket=$1",
    )
    .bind(bucket)
    .bind(started)
    .bind(failures)
    .bind(blocked_until)
    .execute(conn)
    .await
    .map_err(query)?;
    Ok(())
}

fn window_values(window: FailureWindow) -> Result<StoredWindow, AuthError> {
    let micros = |value: std::time::SystemTime| {
        value
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|age| i64::try_from(age.as_micros()).ok())
            .ok_or(AuthError::InvalidRecord)
    };
    Ok((
        window.started.map(micros).transpose()?,
        i32::try_from(window.failures).map_err(|_| AuthError::InvalidRecord)?,
        window.blocked_until.map(micros).transpose()?,
    ))
}

impl PostgresStore<'_> {
    /// 受信任的管理操作。原子替換至多 64 項權限、提升版本並撤銷所有工作階段。版本失效時拒絕。
    ///
    /// ```
    /// # async fn example(store: &ferrum_module_auth::PostgresStore<'_>, owner: ferrum_module_auth::AccountVersion, until: std::time::Instant) {
    /// let result = store.replace_permissions(owner, &[], until).await;
    /// # }
    /// ```
    pub async fn replace_permissions(
        &self,
        expected: AccountVersion,
        permissions: &[Permission],
        deadline: Instant,
    ) -> Result<(), AuthError> {
        if permissions.len() > MAX_PRINCIPAL_SCOPES {
            return Err(AuthError::InvalidRecord);
        }
        let names: Vec<_> = permissions.iter().map(|p| p.0.clone()).collect();
        self.mutate(deadline,async move |conn|{
            let id=number(expected.account.0)?;
            sqlx::query_scalar!("UPDATE ferrum_auth.accounts SET revision=revision+1
                WHERE id=$1 AND revision=$2 AND NOT disabled RETURNING id",id,number(expected.revision)?)
                .fetch_optional(&mut *conn).await.map_err(query)?.ok_or(AuthError::Denied)?;
            sqlx::query!("DELETE FROM ferrum_auth.permissions WHERE account_id=$1",id)
                .execute(&mut *conn).await.map_err(query)?;
            sqlx::query!("INSERT INTO ferrum_auth.permissions(account_id,permission) SELECT $1,unnest($2::text[])",id,&names)
                .execute(&mut *conn).await.map_err(query)?;
            super::sessions::revoke_all(conn,id).await
        }).await
    }

    /// 讀取已驗證主體對應版本的權限。停用、版本不符或超出容量時拒絕。
    ///
    /// ```
    /// # async fn example(store: &ferrum_module_auth::PostgresStore<'_>, session: ferrum_module_auth::Session, until: std::time::Instant) {
    /// let result = store.permissions(session.owner, until).await;
    /// # }
    /// ```
    pub async fn permissions(
        &self,
        expected: AccountVersion,
        deadline: Instant,
    ) -> Result<Vec<Permission>, AuthError> {
        let limit =
            i64::try_from(MAX_PRINCIPAL_SCOPES + 1).map_err(|_| AuthError::Configuration)?;
        self.transaction(deadline, async |conn| {
            let names = sqlx::query_scalar!(
                r#"SELECT p.permission AS "permission?" FROM ferrum_auth.accounts a
                LEFT JOIN ferrum_auth.permissions p ON a.id=p.account_id
                WHERE a.id=$1 AND a.revision=$2 AND NOT a.disabled ORDER BY p.permission LIMIT $3"#,
                number(expected.account.0)?,
                number(expected.revision)?,
                limit
            )
            .fetch_all(conn)
            .await
            .map_err(query)?;
            if names.is_empty() || names.len() > MAX_PRINCIPAL_SCOPES {
                return Err(AuthError::Denied);
            }
            names.into_iter().flatten().map(|s| s.parse()).collect()
        })
        .await
    }
}
