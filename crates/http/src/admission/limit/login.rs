use std::collections::{BTreeSet, HashMap};
use std::sync::Mutex;
use std::time::Duration;

use axum::http::StatusCode;
use ferrum_kernel::GenerationId;
use tokio::time::Instant;

use super::{Quota, Shard};
use crate::RateLimitStats;
use crate::policy::source_identity;

/// 單一登入操作共用的來源桶。每秒補一枚，突發五次，首個半開的 60 秒區間最多 64 次。
/// 容量 16,384 個來源，用盡時拒絕新來源，閒置滿 60 秒且額度已滿才可回收。
pub struct LoginLimit {
    shard: Mutex<Shard>,
    stats: RateLimitStats,
}

impl Default for LoginLimit {
    fn default() -> Self {
        Self {
            shard: Mutex::new(Shard {
                capacity: 16384,
                quota: Quota {
                    generation: GenerationId::FIRST,
                    rate: 1,
                    burst: 5,
                },
                idle: Duration::from_secs(60),
                buckets: HashMap::new(),
                staged: HashMap::new(),
                groups: HashMap::new(),
                reclaim: BTreeSet::new(),
            }),
            stats: RateLimitStats::default(),
        }
    }
}

impl LoginLimit {
    /// 讀取此登入限制器的固定統計，不含來源或帳號。
    ///
    /// ```
    /// assert_eq!(ferrum_http::LoginLimit::default().stats().sources(), 0);
    /// ```
    pub fn stats(&self) -> &RateLimitStats {
        &self.stats
    }

    /// 僅接受框架解析的可信來源。超額回傳 429，無法記帳時回傳 503。
    ///
    /// ```
    /// # fn example(client:ferrum_http::ClientInfo) {
    /// assert!(ferrum_http::LoginLimit::default().admit(client).is_ok());
    /// # }
    /// ```
    pub fn admit(&self, client: crate::ClientInfo) -> Result<(), crate::ApiError> {
        let unavailable = || {
            crate::ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                ferrum_error::error_code!("http.unavailable"),
            )
        };
        self.shard
            .lock()
            .map_err(|_| unavailable())?
            .take(
                source_identity(client.client_ip()),
                Instant::now(),
                &self.stats,
            )
            .map_err(|status| {
                if status == StatusCode::TOO_MANY_REQUESTS {
                    crate::ApiError::new(status, ferrum_error::error_code!("http.rate_limited"))
                } else {
                    unavailable()
                }
            })
    }
}
