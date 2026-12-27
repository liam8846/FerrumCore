//! 以最後觀測結果聚合健康快照，不在探針請求中執行外部 I/O。
//!
//! ```
//! use ferrum_health::Health;
//! use std::time::Instant;
//! let mut health = Health::default();
//! assert!(!health.snapshot(Instant::now()).ready());
//! health.start();
//! assert!(health.snapshot(Instant::now()).ready());
//! ```
#![forbid(unsafe_code)]

use std::collections::{BTreeMap, btree_map::Entry};
use std::time::{Duration, Instant};

use ferrum_error::{ErrorCategory, ErrorMetadata, FerrumError, Retry, error_code};
use ferrum_kernel::{CapabilityId, ModuleId};

#[cfg(test)]
mod tests;

/// 檢查的責任、成本與有效期限。由擁有者依期限完成觀測，再送交聚合器。
#[derive(Clone, Debug)]
pub struct Check {
    /// 唯一檢查名稱。
    pub id: CapabilityId,
    /// 負責執行及維護此檢查的模組。
    pub owner: ModuleId,
    /// 必要檢查失效時禁止接收新工作。
    pub required: bool,
    /// 單次檢查最長耗時。
    pub timeout: Duration,
    /// 成功結果可沿用的最長時間。
    pub ttl: Duration,
}

/// 健康檢查輸入或生命週期不符合契約。
#[derive(Debug, thiserror::Error)]
#[error("健康檢查未登錄、重複、超出預算或結果過時")]
pub struct HealthError;

impl FerrumError for HealthError {
    fn metadata(&self) -> ErrorMetadata {
        ErrorMetadata::new(
            error_code!("health.invalid_check"),
            ErrorCategory::Configuration,
            Retry::Never,
        )
    }
}

/// 內部狀態，外部探針只取必要的布林值。
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum Status {
    /// 初始化中。
    #[default]
    Starting,
    /// 全部檢查正常。
    Healthy,
    /// 選配依賴失效。
    Degraded,
    /// 必要依賴失效。
    Unhealthy,
    /// 必要檢查缺失或過期。
    Unknown,
    /// 已停止接收新工作。
    Draining,
    /// 已停止服務。
    Stopped,
}

/// 指定時間點的不可變探針結果。
#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    status: Status,
    started: bool,
}

impl Snapshot {
    /// 內部診斷的聚合狀態。
    pub fn status(self) -> Status {
        self.status
    }

    /// 初始化是否完成。
    pub fn started(self) -> bool {
        self.started && self.status != Status::Stopped
    }

    /// 程序存活與否，與外部依賴是否暫時可用無關。
    pub fn live(self) -> bool {
        self.status != Status::Stopped
    }

    /// 目前是否可安全接收新工作。
    pub fn ready(self) -> bool {
        matches!(self.status, Status::Healthy | Status::Degraded)
    }
}

struct Observation {
    check: Check,
    result: Option<(Instant, bool)>,
}

/// 最多管理 64 個有時效的依賴觀測。登錄只允許在啟動前進行。
#[derive(Default)]
pub struct Health {
    status: Status,
    started: bool,
    checks: BTreeMap<CapabilityId, Observation>,
}

impl Health {
    /// 登錄一項健康檢查，拒絕重複名稱及不在 1 毫秒至 5 分鐘內的期限。
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use ferrum_health::{Check, Health};
    /// use std::time::Duration;
    /// let mut health = Health::default();
    /// health.register(Check {id:"db".parse()?, owner:"user".parse()?, required:true,
    ///     timeout:Duration::from_secs(1), ttl:Duration::from_secs(5)})?;
    /// # Ok(())
    /// # }
    /// ```
    pub fn register(&mut self, check: Check) -> Result<(), HealthError> {
        if self.status != Status::Starting {
            return Err(HealthError);
        }
        self.insert_check(check)
    }

    /// 於啟動前或正常運作期間動態登錄健康檢查，支援熱重載新增模組檢查。
    pub fn register_live(&mut self, check: Check) -> Result<(), HealthError> {
        if !matches!(self.status, Status::Starting | Status::Healthy) {
            return Err(HealthError);
        }
        self.insert_check(check)
    }

    /// 移除已登錄的健康檢查，通常用於熱重載停用模組。
    pub fn unregister(&mut self, id: &CapabilityId) -> bool {
        self.checks.remove(id).is_some()
    }

    fn insert_check(&mut self, check: Check) -> Result<(), HealthError> {
        let bounds = Duration::from_millis(1)..=Duration::from_secs(300);
        if self.checks.len() >= 64
            || !bounds.contains(&check.timeout)
            || !bounds.contains(&check.ttl)
        {
            return Err(HealthError);
        }
        let Entry::Vacant(entry) = self.checks.entry(check.id.clone()) else {
            return Err(HealthError);
        };
        entry.insert(Observation {
            check,
            result: None,
        });
        Ok(())
    }

    /// 記錄已完成的結果。逾時算失敗，過時的觀測不得覆寫新版。
    ///
    /// ```
    /// # fn main() -> Result<(), Box<dyn std::error::Error>> {
    /// use std::time::{Duration, Instant};
    /// let mut health = ferrum_health::Health::default();
    /// assert!(health.record(&"absent".parse()?, Instant::now(), Duration::ZERO, true).is_err());
    /// # Ok(())
    /// # }
    /// ```
    pub fn record(
        &mut self,
        id: &CapabilityId,
        finished: Instant,
        elapsed: Duration,
        passed: bool,
    ) -> Result<(), HealthError> {
        let observation = self.checks.get_mut(id).ok_or(HealthError)?;
        if observation.result.is_some_and(|(last, _)| finished < last) {
            return Err(HealthError);
        }
        observation.result = Some((finished, passed && elapsed <= observation.check.timeout));
        Ok(())
    }

    /// 僅初始狀態可轉入服務狀態。已排空或停止後無法重新開放。
    pub fn start(&mut self) {
        if self.status == Status::Starting {
            self.status = Status::Healthy;
            self.started = true;
        }
    }

    /// 先撤除就緒，再等待既有工作。
    pub fn drain(&mut self) {
        if self.status != Status::Stopped {
            self.status = Status::Draining;
        }
    }

    /// 標記整個服務已停止。
    pub fn stop(&mut self) {
        self.status = Status::Stopped;
    }

    /// 回傳目前是否就緒以及就緒狀態可持續的最早失效時間。
    /// 未就緒時回傳 `None`；無必要依賴且處於就緒狀態時回傳 `Some(None)`；
    /// 否則回傳 `Some(Some(earliest_expiry))`。
    ///
    /// ```
    /// use ferrum_health::Health;
    /// use std::time::Instant;
    /// let mut health = Health::default();
    /// assert_eq!(health.ready_until(Instant::now()), None);
    /// health.start();
    /// assert_eq!(health.ready_until(Instant::now()), Some(None));
    /// ```
    pub fn ready_until(&self, now: Instant) -> Option<Option<Instant>> {
        if self.status != Status::Healthy {
            return None;
        }
        let mut earliest: Option<Instant> = None;
        for observation in self.checks.values() {
            if !observation.check.required {
                continue;
            }
            let (at, true) = observation.result? else {
                return None;
            };
            let expiry = at.checked_add(observation.check.ttl)?;
            if now >= expiry {
                return None;
            }
            earliest = Some(earliest.map_or(expiry, |current| current.min(expiry)));
        }
        Some(earliest)
    }

    /// 根據目前時間重算新鮮度。未觀測或過期的必要依賴不能宣告就緒。
    ///
    /// ```
    /// let snapshot = ferrum_health::Health::default().snapshot(std::time::Instant::now());
    /// assert!(snapshot.live());
    /// assert!(!snapshot.ready());
    /// ```
    pub fn snapshot(&self, now: Instant) -> Snapshot {
        if self.status != Status::Healthy {
            return Snapshot {
                status: self.status,
                started: self.started,
            };
        }
        let mut status = Status::Healthy;
        for observation in self.checks.values() {
            let fresh = observation.result.filter(|(at, _)| {
                now.checked_duration_since(*at)
                    .is_some_and(|age| age < observation.check.ttl)
            });
            match (observation.check.required, fresh) {
                (_, Some((_, true))) => {}
                (true, Some(_)) => {
                    return Snapshot {
                        status: Status::Unhealthy,
                        started: self.started,
                    };
                }
                (true, None) => status = Status::Unknown,
                (false, _) if status == Status::Healthy => status = Status::Degraded,
                _ => {}
            }
        }
        Snapshot {
            status,
            started: self.started,
        }
    }
}
