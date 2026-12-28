use ferrum_kernel::MAX_PRINCIPAL_SCOPES;
use secrecy::SecretString;

use super::{
    Instant, Permission, PgConnection, PostgresStore, UNIX_EPOCH, clock, number, positive, query,
    time, version,
};
use crate::{
    AccountChange, AccountId, AccountStore, AccountVersion, AuthError, Credentials, FailureWindow,
    LoginDecision, LoginName, PasswordRecord, Session,
};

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
        self.mutate(deadline, async move |conn| {
            let allow_cooling = matches!(&decision, LoginDecision::Issue(_));
            let mut window = lock(conn, expected, allow_cooling).await?;
            let now = clock(conn).await?;
            let current = time(now)?;
            let session = match decision {
                LoginDecision::Reject => {
                    window.failed(current)?;
                    None
                }
                LoginDecision::Issue(digest) => {
                    window = FailureWindow::default();
                    Some(super::sessions::issue(conn, expected, digest, now).await?)
                }
            };
            save(conn, expected.account, window).await?;
            Ok(session)
        })
        .await?
        .ok_or(AuthError::Denied)
    }
}

async fn lock(
    conn: &mut PgConnection,
    expected: AccountVersion,
    allow_cooling: bool,
) -> Result<FailureWindow, AuthError> {
    let row = sqlx::query!(
        "SELECT started,failures,blocked_until FROM ferrum_auth.accounts
        WHERE id=$1 AND revision=$2 AND NOT disabled AND ($3 OR blocked_until IS NULL OR
        blocked_until <= (extract(epoch FROM clock_timestamp())*1000000)::bigint) FOR UPDATE",
        number(expected.account.0)?,
        number(expected.revision)?,
        allow_cooling
    )
    .fetch_optional(conn)
    .await
    .map_err(query)?
    .ok_or(AuthError::Denied)?;
    Ok(FailureWindow {
        started: row.started.map(time).transpose()?,
        failures: row
            .failures
            .try_into()
            .map_err(|_| AuthError::InvalidRecord)?,
        blocked_until: row.blocked_until.map(time).transpose()?,
    })
}

async fn save(
    conn: &mut PgConnection,
    account: AccountId,
    window: FailureWindow,
) -> Result<(), AuthError> {
    let micros = |t: std::time::SystemTime| {
        t.duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|age| i64::try_from(age.as_micros()).ok())
            .ok_or(AuthError::InvalidRecord)
    };
    let failures = i32::try_from(window.failures).map_err(|_| AuthError::InvalidRecord)?;
    sqlx::query!(
        "UPDATE ferrum_auth.accounts SET started=$2,failures=$3,blocked_until=$4 WHERE id=$1",
        number(account.0)?,
        window.started.map(micros).transpose()?,
        failures,
        window.blocked_until.map(micros).transpose()?
    )
    .execute(conn)
    .await
    .map_err(query)?;
    Ok(())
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
