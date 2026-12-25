use super::{
    AuthError, Database, Duration, ErrorCategory, FerrumError, PostgresError, SystemTime,
    UNIX_EPOCH, database,
};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Batch {
    pub(super) deleted: u64,
    pub(super) full: bool,
}

pub(super) async fn sample(db: &Database) -> Option<Duration> {
    let deadline = db
        .operation_deadline()
        .min(tokio::time::Instant::now() + Duration::from_millis(250));
    let lag = db
        .query(deadline, async |conn| {
            sqlx::query_scalar!(
                r#"SELECT greatest(0, floor(extract(epoch FROM statement_timestamp()) - least(
        (SELECT cleanup_at / 1000000.0 FROM ferrum_auth.sessions ORDER BY cleanup_at,id LIMIT 1),
        (SELECT extract(epoch FROM expires) FROM ferrum_auth.operations ORDER BY expires,id LIMIT 1)
    )))::bigint AS "lag!""#
            )
            .fetch_one(conn)
            .await
        })
        .await
        .ok()?;
    Some(Duration::from_secs(lag.try_into().ok()?))
}

pub(super) fn classify(error: PostgresError) -> AuthError {
    match error.metadata().category() {
        ErrorCategory::Forbidden | ErrorCategory::Configuration => AuthError::Configuration,
        _ => database(error),
    }
}

/// 單一服務的清理排程累積統計。各欄位獨立讀取，不包含資料庫內容。
#[derive(Default)]
pub struct CleanupStats {
    full_streak: AtomicU64,
    oldest: AtomicU64,
    sampled: AtomicU64,
    sample_failures: AtomicU64,
    elapsed: AtomicU64,
    runs: AtomicU64,
    failures: AtomicU64,
    deferred: AtomicU64,
    contended: AtomicU64,
    deleted: AtomicU64,
    last_success: AtomicU64,
    backoff: AtomicU64,
    unknown: AtomicU64,
    configuration: AtomicU64,
}

impl CleanupStats {
    /// 此副本最近成功觀測積壓的 Unix 秒數。零表示無有效樣本，跨副本使用時間最新的樣本。
    pub fn sampled_at(&self) -> u64 {
        self.sampled.load(Relaxed)
    }
    /// 此副本觀測失敗的累計次數，失敗時保留前次觀測時間與數值。
    pub fn sample_failures(&self) -> u64 {
        self.sample_failures.load(Relaxed)
    }
    pub(super) fn observe(&self, lag: Option<Duration>) {
        if let (Some(lag), Ok(now)) = (lag, SystemTime::now().duration_since(UNIX_EPOCH)) {
            self.oldest.store(lag.as_secs(), Relaxed);
            self.sampled.store(now.as_secs(), Relaxed);
        } else {
            self.sample_failures.fetch_add(1, Relaxed);
        }
    }
    /// 此副本最近有效樣本的最舊超期秒數。須搭配 sampled_at 判斷時效，未滿一秒或無積壓時為零。
    pub fn oldest_overdue_seconds(&self) -> u64 {
        self.oldest.load(Relaxed)
    }
    /// 連續成功清理中至少一張表達到批次上限的次數，未取得鎖或退避不計入。
    pub fn full_streak(&self) -> u64 {
        self.full_streak.load(Relaxed)
    }
    /// 最近一次成功清理的耗時，單位為微秒，包含連線借用與提交。
    pub fn last_duration_micros(&self) -> u64 {
        self.elapsed.load(Relaxed)
    }

    /// 其他副本持有清理鎖而略過的批次數，不計入成功或失敗次數。
    pub fn contended(&self) -> u64 {
        self.contended.load(Relaxed)
    }

    pub(super) fn skip(&self) {
        self.contended.fetch_add(1, Relaxed);
    }

    /// 開始的批次數。
    pub fn runs(&self) -> u64 {
        self.runs.load(Relaxed)
    }
    /// 停止排程的失敗次數。
    pub fn failures(&self) -> u64 {
        self.failures.load(Relaxed)
    }
    /// 送出寫入前延後的批次數。
    pub fn deferred(&self) -> u64 {
        self.deferred.load(Relaxed)
    }
    /// 已提交刪除的工作階段及操作紀錄總數。
    pub fn deleted(&self) -> u64 {
        self.deleted.load(Relaxed)
    }
    /// 最近成功的 Unix 秒數，尚無成功紀錄時為零。
    pub fn last_success(&self) -> u64 {
        self.last_success.load(Relaxed)
    }
    /// 目前退避秒數，正常排程時為零。
    pub fn backoff(&self) -> u64 {
        self.backoff.load(Relaxed)
    }
    /// 交易結果未明而停止的次數。
    pub fn unknown(&self) -> u64 {
        self.unknown.load(Relaxed)
    }
    /// 權限或結構設定異常而停止的次數。
    pub fn configuration(&self) -> u64 {
        self.configuration.load(Relaxed)
    }
    pub(super) fn start(&self) {
        self.runs.fetch_add(1, Relaxed);
        self.backoff.store(0, Relaxed);
    }
    pub(super) fn success(&self, batch: Batch, elapsed: Duration) {
        self.deleted.fetch_add(batch.deleted, Relaxed);
        self.elapsed.store(
            u64::try_from(elapsed.as_micros()).unwrap_or(u64::MAX),
            Relaxed,
        );
        if batch.full {
            self.full_streak.fetch_add(1, Relaxed);
        } else {
            self.full_streak.store(0, Relaxed);
        }
        if let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) {
            self.last_success.store(now.as_secs(), Relaxed);
        }
    }
    pub(super) fn defer(&self, delay: Duration) {
        self.deferred.fetch_add(1, Relaxed);
        self.backoff.store(delay.as_secs(), Relaxed);
    }
    pub(super) fn fail(&self, error: AuthError) {
        self.failures.fetch_add(1, Relaxed);
        match error {
            AuthError::ResultUnknown => {
                self.unknown.fetch_add(1, Relaxed);
            }
            AuthError::Configuration => {
                self.configuration.fetch_add(1, Relaxed);
            }
            _ => {}
        }
    }
}
