use crate::{AccountVersion, AuthError};
use std::num::NonZeroU64;
use std::time::{Duration, Instant, SystemTime};

/// 由儲存層配置的穩定工作階段識別碼，輪替時保持不變。
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
pub struct SessionId(pub NonZeroU64);

/// 僅供索引使用的 32 位元組 SHA-256 摘要。禁止傳入原始憑證。
#[derive(Clone, Eq, PartialEq, Hash)]
pub struct SessionDigest(pub [u8; 32]);

/// 已驗證的工作階段快照，不包含原始憑證及摘要。
#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Session {
    /// 穩定識別碼。
    pub id: SessionId,
    /// 建立時的帳號授權版本。
    pub owner: AccountVersion,
    /// 每次輪替須原子遞增，禁止回繞。
    pub generation: NonZeroU64,
    /// 首次建立時間，更新時保留。
    pub created: SystemTime,
    /// 最近一次已記錄的活動時間。一般驗證的未記錄活動可落後不足 60 秒。
    pub last_used: SystemTime,
}

#[cfg(any(feature = "postgres", test))]
pub(crate) const REVOCATION_WINDOW: Duration = Duration::from_secs(300);
#[cfg(any(feature = "postgres", test))]
pub(crate) const RETIRED_LIMIT: u16 = 64;

impl Session {
    const LIFETIME: Duration = Duration::from_secs(43_200);

    #[cfg(any(feature = "postgres", test))]
    pub(crate) fn cookie_age(&self, now: SystemTime) -> Result<Duration, AuthError> {
        let elapsed = now
            .duration_since(self.created)
            .map_err(|_| AuthError::Denied)?;
        let seconds = Self::LIFETIME.saturating_sub(elapsed).as_secs();
        if seconds == 0 {
            return Err(AuthError::Denied);
        }
        Ok(Duration::from_secs(seconds))
    }

    #[cfg(any(feature = "postgres", test))]
    pub(crate) fn activity_due(&self, now: SystemTime) -> bool {
        now.duration_since(self.last_used)
            .is_ok_and(|age| age >= Duration::from_secs(60))
    }

    /// 單一帳號同時有效的工作階段上限，超額撤銷最舊者。
    pub const MAX_ACTIVE: usize = 5;

    /// 核對版本及期限。閒置滿 30 分鐘、建立滿 12 小時或時間異常均失效。
    /// 另須在同一交易確認帳號未停用且工作階段未撤銷。
    ///
    /// ```
    /// use ferrum_module_auth::{AccountId, AccountVersion, Session, SessionId};
    /// use std::{num::NonZeroU64, time::{SystemTime, Duration}};
    /// let id = NonZeroU64::MIN;
    /// let owner = AccountVersion { account: AccountId(id), revision: id };
    /// let created = SystemTime::UNIX_EPOCH;
    /// let session = Session { id: SessionId(id), owner, generation: id, created, last_used: created };
    /// assert!(session.active(owner, created));
    /// assert!(!session.active(owner, created + Duration::from_secs(1800)));
    /// ```
    pub fn active(&self, current: AccountVersion, now: SystemTime) -> bool {
        self.owner == current
            && self.last_used >= self.created
            && now
                .duration_since(self.created)
                .is_ok_and(|age| age < Self::LIFETIME)
            && now
                .duration_since(self.last_used)
                .is_ok_and(|age| age < Duration::from_secs(1_800))
    }
}

/// 跨副本共享的工作階段契約。各操作須遵守父截止時間，在交易內核對帳號狀態和版本。
/// 逾時或提交未明回傳 `ResultUnknown`，無效憑證回傳 `Denied`。
pub trait SessionStore: Send + Sync {
    /// 先查證憑證，距上次紀錄滿 60 秒才更新活動時間。閒置期限以已記錄時間為準，
    /// 可能比最後一次請求早不足 60 秒到期，禁止復活已失效的紀錄。
    fn validate(
        &self,
        digest: &SessionDigest,
        deadline: Instant,
    ) -> impl Future<Output = Result<Session, AuthError>> + Send;

    /// 原子消耗舊摘要並遞增世代，並行輪替只能一次成功。保留原始絕對期限。
    /// 剩餘絕對期限不足一整秒時拒絕輪替並保留原憑證。
    /// 五分鐘內已保留 64 個撤銷關聯時回傳 Busy，不得提前覆蓋。
    fn rotate(
        &self,
        old: &SessionDigest,
        new: SessionDigest,
        deadline: Instant,
    ) -> impl Future<Output = Result<Session, AuthError>> + Send;

    /// 冪等撤銷單一工作階段，已不存在時仍成功。輪替後五分鐘內舊摘要僅可撤銷同一工作階段。
    fn revoke(
        &self,
        digest: &SessionDigest,
        deadline: Instant,
    ) -> impl Future<Output = Result<(), AuthError>> + Send;

    /// 核對當前工作階段後，原子撤銷該帳號全部工作階段。
    fn revoke_all(
        &self,
        current: &SessionDigest,
        deadline: Instant,
    ) -> impl Future<Output = Result<(), AuthError>> + Send;
}
