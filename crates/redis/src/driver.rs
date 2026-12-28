use crate::RedisError;
use redis::{AsyncConnectionConfig, Cmd, aio::MultiplexedConnection};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, Semaphore};
use tokio::time::timeout_at;

mod quota;
mod settings;
#[cfg(test)]
mod tests;
pub use quota::Quota;

const UNAVAILABLE: RedisError = RedisError::Unavailable;
const BREAK: Duration = Duration::from_millis(500);

struct Slot {
    connection: Option<MultiplexedConnection>,
    retry_at: Instant,
}

#[derive(Default)]
struct Counters {
    failures: AtomicU64,
    connects: AtomicU64,
}

/// 不含連線或秘密的累計觀測控制代碼。關閉及釋放驅動後仍可讀取最後的計數。
#[derive(Default, Clone)]
pub struct RedisStats(Arc<Counters>);

impl RedisStats {
    /// 回傳已核對的連線數與結果未明次數，兩者均單調累計。
    ///
    /// ```
    /// let stats = ferrum_redis::RedisStats::default();
    /// assert_eq!(stats.counts(), (0, 0));
    /// ```
    pub fn counts(&self) -> (u64, u64) {
        (
            self.0.connects.load(Ordering::Relaxed),
            self.0.failures.load(Ordering::Relaxed),
        )
    }
}

struct Flight<'a> {
    slot: &'a mut Slot,
    stats: &'a Counters,
    submitted: bool,
    confirmed: bool,
}

impl Drop for Flight<'_> {
    fn drop(&mut self) {
        if !self.confirmed {
            self.slot.retry_at = Instant::now() + BREAK;
            if self.submitted {
                self.stats.failures.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

/// 一個經 TLS 與 ACL 驗證的連線槽，最多十六個進入者。連線不跨取消或未明結果重用。
pub struct Redis {
    settings: settings::Settings,
    slot: Mutex<Slot>,
    admission: Semaphore,
    stats: RedisStats,
}

impl Redis {
    /// 只在啟用後呼叫。以受控環境及檔案建立連線並核對 ACL，期限或驗證失敗即拒絕。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_redis::RedisError> {
    /// use ferrum_redis::{Redis, RedisError};
    /// use std::time::{Duration, Instant};
    /// assert!(matches!(Redis::connect(Instant::now()).await, Err(RedisError::Unavailable)));
    /// # let Some(root) = std::env::var_os("FERRUM_REDIS_ISOLATED_DOCS") else { return Ok(()) };
    /// # let root = std::path::PathBuf::from(root);
    /// # assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    /// # assert!(root.file_name().and_then(|v| v.to_str()).is_some_and(|v| v.starts_with("ferrum-redis-doc-")));
    /// # assert_eq!(std::env::var("FERRUM_REDIS_HOST").as_deref(), Ok("127.0.0.1"));
    /// # assert_eq!(std::env::var_os("FERRUM_REDIS_PASSWORD_FILE"), Some(root.join("service.pass").into_os_string()));
    /// let end = Instant::now() + Duration::from_secs(2);
    /// let client = Redis::connect(end).await?;
    /// assert_eq!(client.stats().counts(), (1, 0));
    /// # client.close(end).await?;
    /// # assert_eq!(client.connections(), 1);
    /// # assert_eq!(client.failures(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn connect(end: Instant) -> Result<Self, RedisError> {
        let end = end.min(Instant::now() + Duration::from_secs(2));
        if Instant::now() >= end {
            return Err(UNAVAILABLE);
        }
        let jobs = ferrum_runtime::Blocking::new(1).map_err(|_| UNAVAILABLE)?;
        let settings = jobs
            .run(end, move || settings::load(end))
            .await
            .map_err(|_| UNAVAILABLE)?;
        jobs.drain(end).await.map_err(|_| UNAVAILABLE)?;
        let redis = Self {
            settings: settings?,
            slot: Mutex::new(Slot {
                connection: None,
                retry_at: Instant::now(),
            }),
            admission: Semaphore::new(16),
            stats: RedisStats::default(),
        };
        redis.probe(end).await?;
        Ok(redis)
    }

    async fn dial(&self, end: Instant) -> Result<MultiplexedConnection, RedisError> {
        let remaining = end
            .checked_duration_since(Instant::now())
            .ok_or(UNAVAILABLE)?;
        let config = AsyncConnectionConfig::new()
            .set_connection_timeout(Some(remaining))
            .set_response_timeout(Some(Duration::from_secs(1)))
            .set_pipeline_buffer_size(1)
            .set_concurrency_limit(1);
        let mut connection = self
            .settings
            .client()?
            .get_multiplexed_async_connection_with_config(&config)
            .await
            .map_err(|_| UNAVAILABLE)?;
        let actual: String = redis::cmd("ACL")
            .arg("WHOAMI")
            .query_async(&mut connection)
            .await
            .map_err(|_| UNAVAILABLE)?;
        if actual != self.settings.user {
            return Err(UNAVAILABLE);
        }
        self.stats.0.connects.fetch_add(1, Ordering::Relaxed);
        Ok(connection)
    }

    async fn command<T: redis::FromRedisValue, R>(
        &self,
        command: &Cmd,
        end: Instant,
        decode: fn(T) -> Result<R, RedisError>,
    ) -> Result<R, RedisError> {
        let _permit = self
            .admission
            .try_acquire()
            .map_err(|_| RedisError::Capacity)?;
        let end = end.min(Instant::now() + Duration::from_secs(1));
        let mut slot = timeout_at(end.into(), self.slot.lock())
            .await
            .map_err(|_| UNAVAILABLE)?;
        let now = Instant::now();
        if self.admission.is_closed() || now >= end || now < slot.retry_at {
            return Err(UNAVAILABLE);
        }
        let mut flight = Flight {
            slot: &mut slot,
            stats: &self.stats.0,
            submitted: false,
            confirmed: false,
        };
        let mut connection = match flight.slot.connection.take() {
            Some(live) => live,
            None => timeout_at(end.into(), self.dial(end))
                .await
                .map_err(|_| UNAVAILABLE)??,
        };
        if Instant::now() >= end {
            return Err(UNAVAILABLE);
        }
        flight.submitted = true;
        let reply = timeout_at(end.into(), command.query_async(&mut connection)).await;
        let value = match reply {
            Ok(Ok(value)) if Instant::now() < end => decode(value),
            _ => Err(RedisError::Unknown),
        };
        if matches!(value, Ok(_) | Err(RedisError::Capacity)) {
            flight.slot.connection = Some(connection);
            flight.confirmed = true;
        } else if !matches!(value, Err(RedisError::Unknown)) {
            flight.submitted = false;
        }
        value
    }

    /// 驗證 PONG，不記錄回覆。失敗時不可用於放行請求。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_redis::RedisError> {
    /// use ferrum_redis::{Redis, RedisError};
    /// use std::time::{Duration, Instant};
    /// # assert!(matches!(Redis::connect(Instant::now()).await, Err(RedisError::Unavailable)));
    /// # let Some(root) = std::env::var_os("FERRUM_REDIS_ISOLATED_DOCS") else { return Ok(()) };
    /// # let root = std::path::PathBuf::from(root);
    /// # assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    /// # assert!(root.file_name().and_then(|v| v.to_str()).is_some_and(|v| v.starts_with("ferrum-redis-doc-")));
    /// # assert_eq!(std::env::var("FERRUM_REDIS_HOST").as_deref(), Ok("127.0.0.1"));
    /// # assert_eq!(std::env::var_os("FERRUM_REDIS_PASSWORD_FILE"), Some(root.join("service.pass").into_os_string()));
    /// let end = Instant::now() + Duration::from_secs(2);
    /// let client = Redis::connect(end).await?;
    /// assert_eq!(client.probe(Instant::now()).await, Err(RedisError::Unavailable));
    /// client.probe(end).await?;
    /// # client.close(end).await?;
    /// # assert_eq!(client.connections(), 1);
    /// # assert_eq!(client.failures(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn probe(&self, end: Instant) -> Result<(), RedisError> {
        self.command(&redis::cmd("PING"), end, |pong: String| {
            (pong == "PONG").then_some(()).ok_or(UNAVAILABLE)
        })
        .await
    }

    /// 取得不延長連線或密碼生命週期的計數控制代碼。
    pub fn stats(&self) -> RedisStats {
        self.stats.clone()
    }

    /// 成功核對身分的連線次數，包括首次連線。
    pub fn connections(&self) -> u64 {
        self.stats.counts().0
    }

    /// 已送出且無法確認結果的操作次數。
    pub fn failures(&self) -> u64 {
        self.stats.counts().1
    }

    /// 拒絕新工作，等候借出者歸還後釋放連線，逾時回報未明。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() -> Result<(), ferrum_redis::RedisError> {
    /// use ferrum_redis::{Redis, RedisError};
    /// use std::time::{Duration, Instant};
    /// # assert!(matches!(Redis::connect(Instant::now()).await, Err(RedisError::Unavailable)));
    /// # let Some(root) = std::env::var_os("FERRUM_REDIS_ISOLATED_DOCS") else { return Ok(()) };
    /// # let root = std::path::PathBuf::from(root);
    /// # assert_eq!(root.parent(), Some(std::env::temp_dir().as_path()));
    /// # assert!(root.file_name().and_then(|v| v.to_str()).is_some_and(|v| v.starts_with("ferrum-redis-doc-")));
    /// # assert_eq!(std::env::var("FERRUM_REDIS_HOST").as_deref(), Ok("127.0.0.1"));
    /// # assert_eq!(std::env::var_os("FERRUM_REDIS_PASSWORD_FILE"), Some(root.join("service.pass").into_os_string()));
    /// let end = Instant::now() + Duration::from_secs(2);
    /// let client = Redis::connect(end).await?;
    /// assert_eq!(client.close(Instant::now()).await, Err(RedisError::Unknown));
    /// assert_eq!(client.probe(end).await, Err(RedisError::Capacity));
    /// client.close(end).await?;
    /// # assert_eq!(client.connections(), 1);
    /// # assert_eq!(client.failures(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub async fn close(&self, end: Instant) -> Result<(), RedisError> {
        self.admission.close();
        if Instant::now() >= end {
            return Err(RedisError::Unknown);
        }
        let mut slot = timeout_at(end.into(), self.slot.lock())
            .await
            .map_err(|_| RedisError::Unknown)?;
        slot.connection = None;
        (Instant::now() < end)
            .then_some(())
            .ok_or(RedisError::Unknown)
    }
}
