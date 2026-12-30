use crate::{
    AccountId, AccountVersion, AuthError, Credentials, LoginName, Password, PasswordRecord,
    Session, SessionDigest,
};
use std::time::Instant;

/// 密碼工作須有界，不得持有資料庫連線或在截止後回傳成功。
pub trait PasswordService: Send + Sync {
    /// 驗證新密碼政策，使用獨立安全亂數鹽產生儲存紀錄。
    fn hash(
        &self,
        password: Password,
        deadline: Instant,
    ) -> impl Future<Output = Result<PasswordRecord, AuthError>> + Send;

    /// 比對失敗回傳 false。未知帳號以 None 執行相同成本的工作且不得成功。
    fn verify(
        &self,
        password: Password,
        record: Option<PasswordRecord>,
        deadline: Instant,
    ) -> impl Future<Output = Result<bool, AuthError>> + Send;
}

/// 已由呼叫端授權的管理操作，禁止直接映射外部輸入。
pub enum AccountChange {
    /// 保存新密碼紀錄、提升版本並撤銷所有工作階段。
    Password(PasswordRecord),
    /// 停用帳號、提升版本並撤銷所有工作階段。
    Disable,
}

/// 密碼比對結果，儲存層仍須以最新帳號狀態決定是否接受。
pub enum LoginDecision {
    /// 非冷卻期間原子記錄一次失敗，不建立工作階段。
    Reject,
    /// 僅於允許登入時保存摘要，清除失敗計數並執行工作階段上限。
    Issue(SessionDigest),
}

/// 密碼驗證後的最終化目標。未知或停用帳號只可進入誘餌拒絕路徑。
pub enum LoginTarget {
    /// 重新核對已讀取的有效帳號版本。
    Account(AccountVersion),
    /// 依正規化名稱分散至不可登入的誘餌狀態。
    Decoy(LoginName),
}

/// 受信任的帳號儲存邊界。所有操作受父截止時間限制，結果未明時禁止重送。
pub trait AccountStore: Send + Sync {
    /// 由已授權的管理操作建立帳號，正規化名稱重複時回傳 Conflict。
    fn create(
        &self,
        name: LoginName,
        record: PasswordRecord,
        deadline: Instant,
    ) -> impl Future<Output = Result<AccountId, AuthError>> + Send;

    /// 管理操作須在同一交易內核對版本、變更狀態並撤銷工作階段。
    fn change(
        &self,
        expected: AccountVersion,
        change: AccountChange,
        deadline: Instant,
    ) -> impl Future<Output = Result<(), AuthError>> + Send;

    /// 只讀取可驗證登入的帳號快照。不存在或停用時回傳 None；冷卻期間仍回傳紀錄供等成本驗證。
    fn credentials(
        &self,
        name: &LoginName,
        deadline: Instant,
    ) -> impl Future<Output = Result<Option<Credentials>, AuthError>> + Send;

    /// 原子複核版本與停用狀態。錯誤密碼僅在非冷卻期間推進視窗；正確密碼清除視窗並建立工作階段。
    fn finish(
        &self,
        expected: AccountVersion,
        decision: LoginDecision,
        deadline: Instant,
    ) -> impl Future<Output = Result<Session, AuthError>> + Send;

    /// 最終化一次密碼驗證。正式儲存應讓誘餌拒絕與帳號拒絕執行相同形狀的工作。
    fn finish_attempt(
        &self,
        target: LoginTarget,
        decision: LoginDecision,
        deadline: Instant,
    ) -> impl Future<Output = Result<Session, AuthError>> + Send {
        async move {
            match target {
                LoginTarget::Account(expected) => self.finish(expected, decision, deadline).await,
                LoginTarget::Decoy(_) => Err(AuthError::Denied),
            }
        }
    }
}

pub(crate) fn check(deadline: Instant) -> Result<(), AuthError> {
    if Instant::now() >= deadline {
        return Err(AuthError::ResultUnknown);
    }
    Ok(())
}

/// 查詢帳號、離線比對密碼，再於交易內複核並簽發工作階段。呼叫端產生新憑證並只傳入摘要。
/// 不存在、停用及錯誤密碼均回傳 Denied。冷卻期間仍以有界服務驗證密碼並原子恢復正確登入。逾時後不開始新的寫入。
///
/// ```
/// # use ferrum_module_auth::{AccountStore, PasswordService, Password, SessionDigest, login};
/// # async fn example(store: &impl AccountStore, service: &impl PasswordService, password: Password, digest: SessionDigest, name: &ferrum_module_auth::LoginName) {
/// let result = login(store, service, name, password,
///     digest, std::time::Instant::now()).await;
/// assert!(matches!(result, Err(ferrum_module_auth::AuthError::ResultUnknown)));
/// # }
/// ```
pub async fn login(
    store: &impl AccountStore,
    service: &impl PasswordService,
    name: &LoginName,
    password: Password,
    digest: SessionDigest,
    deadline: Instant,
) -> Result<Session, AuthError> {
    check(deadline)?;
    let credentials = store.credentials(name, deadline).await?;
    check(deadline)?;
    let (target, version, record) = match credentials {
        Some(value) => (
            LoginTarget::Account(value.version),
            Some(value.version),
            Some(value.record),
        ),
        None => (LoginTarget::Decoy(name.clone()), None, None),
    };
    let verified = service.verify(password, record, deadline).await?;
    check(deadline)?;
    let decision = if verified && version.is_some() {
        LoginDecision::Issue(digest)
    } else {
        LoginDecision::Reject
    };
    let session = store.finish_attempt(target, decision, deadline).await?;
    check(deadline)?;
    if !verified || version.is_none_or(|expected| session.owner != expected) {
        return Err(AuthError::Denied);
    }
    Ok(session)
}
