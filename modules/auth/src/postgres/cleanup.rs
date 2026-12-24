use super::*;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

pub(super) fn classify(error: PostgresError) -> AuthError {
    match error.metadata().category() {
        ErrorCategory::Forbidden | ErrorCategory::Configuration => AuthError::Configuration,
        _ => database(error),
    }
}

/// 單一服務的清理排程累積統計。各欄位獨立讀取，不包含資料庫內容。
#[derive(Default)]
pub struct CleanupStats {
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
    pub(super) fn success(&self, count: u64) {
        self.deleted.fetch_add(count, Relaxed);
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
