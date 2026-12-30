use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ferrum_health::Check;
use tokio::sync::Mutex;
use tokio::time::{Instant as Clock, timeout_at};

use crate::routes::HealthState;
use crate::{Application, Endpoint, ServerError};

#[cfg(test)]
mod tests;

/// 僅傳遞計量所需的固定欄位，不傳送請求物件、詳細路徑或識別碼。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestEvent {
    /// 已進入接收層。
    Started,
    /// 包含錯誤與取消在內，每筆開始事件對應一次結束。
    Finished {
        /// 產生回應時的狀態碼，取消時為空。
        status: Option<u16>,
        /// 自接收到產生回應或取消的時間。
        elapsed: Duration,
    },
}

/// 單一服務的限流計數器，不含來源位址或請求識別碼。
#[derive(Default)]
pub struct RateLimitStats {
    #[cfg(feature = "redis")]
    pub(crate) redis: std::sync::OnceLock<crate::redis_support::Distributed>,
    pub(crate) sources: AtomicUsize,
    pub(crate) per_ip: AtomicUsize,
    pub(crate) global: AtomicUsize,
    pub(crate) preflight: AtomicUsize,
    pub(crate) capacity: AtomicUsize,
    pub(crate) proxy_fallback: AtomicUsize,
}

impl RateLimitStats {
    /// Redis 身分核對成功與命令未明次數。未啟用時不提供，連線釋放後仍保留最終計數。
    ///
    /// ```
    /// assert!(ferrum_http::RateLimitStats::default().redis_counts().is_none());
    /// ```
    #[cfg(feature = "redis")]
    pub fn redis_counts(&self) -> Option<(u64, u64)> {
        Some(self.redis.get()?.stats.counts())
    }

    /// 目前保留的來源桶數，含等待回收的閒置桶。
    pub fn sources(&self) -> usize {
        self.sources.load(Ordering::Relaxed)
    }
    /// 來源超額拒絕總次數。
    pub fn per_ip(&self) -> usize {
        self.per_ip.load(Ordering::Relaxed)
    }
    /// 一般共用桶超額拒絕總次數。
    pub fn global(&self) -> usize {
        self.global.load(Ordering::Relaxed)
    }
    /// 預檢共用桶超額拒絕總次數。
    pub fn preflight(&self) -> usize {
        self.preflight.load(Ordering::Relaxed)
    }
    /// 全域或群組建立額度不足、容量替換或分片暫時無公平替換來源的總次數。
    pub fn capacity(&self) -> usize {
        self.capacity.load(Ordering::Relaxed)
    }
    /// 可信代理無有效轉送來源而使用對端的總次數。
    pub fn proxy_fallback(&self) -> usize {
        self.proxy_fallback.load(Ordering::Relaxed)
    }
}

pub(crate) type Observer = Arc<dyn Fn(RequestEvent) + Send + Sync>;
pub(crate) type Contract = Arc<dyn Fn(&[&Endpoint]) -> Result<String, ServerError> + Send + Sync>;
pub(crate) type MetricsRenderer = Arc<dyn Fn() -> String + Send + Sync>;
type Observation = Pin<Box<dyn Future<Output = bool> + Send>>;

pub(crate) struct MetricsEndpoint {
    pub(crate) bind: std::net::SocketAddr,
    pub(crate) render: MetricsRenderer,
}

pub(crate) struct Timing<'a> {
    observer: &'a Observer,
    start: tokio::time::Instant,
    status: Option<u16>,
}

impl<'a> Timing<'a> {
    pub(crate) fn new(observer: &'a Observer, start: tokio::time::Instant) -> Self {
        observer(RequestEvent::Started);
        Self {
            observer,
            start,
            status: None,
        }
    }
    pub(crate) fn finish(mut self, status: u16) {
        self.status = Some(status);
    }
}

impl Drop for Timing<'_> {
    fn drop(&mut self) {
        (self.observer)(RequestEvent::Finished {
            status: self.status,
            elapsed: self.start.elapsed(),
        });
    }
}

pub(crate) struct Monitor {
    pub(crate) check: Check,
    state: HealthState,
    observe: Box<dyn Fn(Instant) -> Observation + Send + Sync>,
    serial: Mutex<()>,
}

impl Monitor {
    pub(crate) async fn check(&self) -> Result<(), ServerError> {
        self.observe_until(None).await
    }

    pub(crate) async fn check_until(&self, parent: Clock) -> Result<(), ServerError> {
        self.observe_until(Some(parent)).await
    }

    async fn observe_until(&self, parent: Option<Clock>) -> Result<(), ServerError> {
        let start = Clock::now();
        let local = start + self.check.timeout;
        let end = parent.map_or(local, |until| until.min(local));
        let _guard = timeout_at(end, self.serial.lock())
            .await
            .map_err(|_| ServerError::Dependency)?;
        if Clock::now() >= end {
            return Err(ServerError::Dependency);
        }
        let observed = timeout_at(end, (self.observe)(end.into_std())).await;
        let elapsed = start.elapsed();
        if end < local && Clock::now() >= end {
            return Err(ServerError::Dependency);
        }
        let passed = observed.unwrap_or(false) && Clock::now() < end;
        let now = Instant::now();
        self.state
            .with_write(|health| health.record(&self.check.id, now, elapsed, passed))?
            .map_err(|_| ServerError::State)?;
        if !passed || elapsed > self.check.timeout {
            return Err(ServerError::Dependency);
        }
        Ok(())
    }

    pub(crate) async fn watch(self: Arc<Self>) -> Result<(), ServerError> {
        let interval = self.check.ttl / 3;
        let mut healthy = true;
        loop {
            tokio::time::sleep(interval).await;
            let status = match self.check().await {
                Ok(()) => true,
                Err(ServerError::Dependency) => false,
                Err(error) => return Err(error),
            };
            if status != healthy {
                let code = (!status).then(|| ServerError::Dependency.code());
                ferrum_observability::event("health.changed", code);
                healthy = status;
            }
        }
    }
}

impl Application {
    /// 取得跨設定世代沿用的限流統計。可在啟動前保留此控制代碼供監控讀取。
    ///
    /// ```
    /// let stats = ferrum_http::Application::default().rate_limit_stats();
    /// assert_eq!(stats.sources(), 0);
    /// ```
    pub fn rate_limit_stats(&self) -> Arc<RateLimitStats> {
        Arc::clone(&self.rate_stats)
    }

    /// 登錄本機模板的必要外部能力（最多 16 個不同 `Check.id`）。啟動與重載前預檢，之後定期更新快照。
    /// 禁止重複登錄相同檢查識別碼。觀測期間不在請求路徑執行外部操作。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_http::ServerError>{
    /// use std::time::Duration;
    /// let check=ferrum_health::Check{id:"db.ready".parse()?,owner:"db".parse()?,required:true,
    ///     timeout:Duration::from_secs(1),ttl:Duration::from_secs(6)};
    /// let app=ferrum_http::Application::default().require(check,||async{true})?;
    /// # Ok(())}
    /// ```
    pub fn require<F, Fut>(self, check: Check, observe: F) -> Result<Self, ServerError>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        self.require_until(check, move |_| observe())
    }

    /// 登錄必要能力並傳遞包含等候鎖在內的最早絕對期限。重複、逾量或期限無效時拒絕。
    ///
    /// ```
    /// # fn main()->Result<(),ferrum_http::ServerError>{
    /// use std::time::{Duration, Instant};
    /// let check = ferrum_health::Check { id:"db.ready".parse()?, owner:"db".parse()?,
    ///     required:true, timeout:Duration::from_secs(1), ttl:Duration::from_secs(6) };
    /// let app = ferrum_http::Application::default()
    ///     .require_until(check, |end| async move { Instant::now() < end })?;
    /// assert_eq!(app.module_count(), 0);
    /// # Ok(()) }
    /// ```
    pub fn require_until<F, Fut>(mut self, check: Check, observe: F) -> Result<Self, ServerError>
    where
        F: Fn(Instant) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send + 'static,
    {
        if self.monitors.len() >= 16
            || self
                .monitors
                .iter()
                .any(|existing| existing.check.id == check.id)
            || !check.required
            || check.timeout > check.ttl / 3
        {
            return Err(ServerError::Dependency);
        }
        self.health
            .with_write(|health| health.register(check.clone()))?
            .map_err(|_| ServerError::Dependency)?;
        self.monitors.push(Arc::new(Monitor {
            check,
            state: Arc::clone(&self.health),
            observe: Box::new(move |end| Box::pin(observe(end))),
            serial: Mutex::new(()),
        }));
        Ok(self)
    }

    /// 安裝一個行程內的非阻塞觀測入口，同一份記錄器沿用於所有路由世代。
    ///
    /// ```
    /// assert!(ferrum_http::Application::default().observe(|_|{}).is_ok());
    /// ```
    pub fn observe(
        mut self,
        observer: impl Fn(RequestEvent) + Send + Sync + 'static,
    ) -> Result<Self, ServerError> {
        if self.observer.is_some() {
            return Err(ServerError::invalid_route(
                crate::RouteDiagnostic::new(crate::RouteIssue::DuplicateComponent)
                    .with_field("observer"),
            ));
        }
        self.observer = Some(Arc::new(observer));
        Ok(self)
    }

    /// 為啟用的公開路由建立契約，候選文件錯誤時拒絕整次變更。
    ///
    /// ```
    /// use ferrum_http::{RouteDiagnostic, RouteIssue, ServerError};
    /// let app = ferrum_http::Application::default()
    ///     .contract(|_| Err(ServerError::invalid_route(RouteDiagnostic::new(RouteIssue::InvalidContract))));
    /// assert!(app.is_ok());
    /// ```
    pub fn contract(
        mut self,
        render: impl Fn(&[&Endpoint]) -> Result<String, ServerError> + Send + Sync + 'static,
    ) -> Result<Self, ServerError> {
        if self.contract.is_some() {
            return Err(ServerError::invalid_route(
                crate::RouteDiagnostic::new(crate::RouteIssue::DuplicateComponent)
                    .with_field("contract"),
            ));
        }
        self.contract = Some(Arc::new(render));
        Ok(self)
    }

    /// 安裝選配的內網 Prometheus `/metrics` 拉取端點，禁止綁定未指定位址（`0.0.0.0` 或 `::`）。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// let bind: std::net::SocketAddr = "127.0.0.1:9090"
    ///     .parse()
    ///     .map_err(|_| ferrum_http::ServerError::Argument)?;
    /// let app = ferrum_http::Application::default().metrics_endpoint(bind, String::new)?;
    /// assert_eq!(app.module_count(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn metrics_endpoint(
        mut self,
        bind: std::net::SocketAddr,
        render: impl Fn() -> String + Send + Sync + 'static,
    ) -> Result<Self, ServerError> {
        if self.metrics.is_some() || bind.ip().is_unspecified() {
            return Err(ServerError::Argument);
        }
        self.metrics = Some(MetricsEndpoint {
            bind,
            render: Arc::new(render),
        });
        Ok(self)
    }
}

pub(crate) const MAX_CONFIGURERS: usize = 16;
pub(crate) const MAX_MAINTENANCE: usize = 16;

pub(crate) type Configure = Box<
    dyn FnOnce(Application, &ferrum_config::Settings, bool) -> Result<Application, ServerError>
        + Send
        + Sync,
>;
pub(crate) type Maintenance = Box<
    dyn FnOnce(
            tokio::sync::watch::Receiver<()>,
        ) -> Pin<Box<dyn Future<Output = Result<(), ServerError>> + Send>>
        + Send
        + Sync,
>;

impl Application {
    /// 以啟動時的同一份設定依註冊順序組裝需要重啟的模組（最多 16 個）。
    /// 第三參數表示僅輸出契約。超過上限或於回呼內巢狀登錄組態器會拒絕啟動。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// let app = ferrum_http::Application::default()
    ///     .configure(|app, _, _| Ok(app))?
    ///     .configure(|app, _, _| Ok(app))?;
    /// assert_eq!(app.module_count(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn configure(
        mut self,
        configure: impl FnOnce(Self, &ferrum_config::Settings, bool) -> Result<Self, ServerError>
        + Send
        + Sync
        + 'static,
    ) -> Result<Self, ServerError> {
        if self.configurers.len() >= MAX_CONFIGURERS {
            return Err(ServerError::invalid_route(
                crate::RouteDiagnostic::new(crate::RouteIssue::ComponentCapacityExceeded)
                    .with_field("configure"),
            ));
        }
        self.configurers.push(Box::new(configure));
        Ok(self)
    }

    /// 登錄由伺服器併發監督的維護工作（最多 16 個）。
    /// 關閉通知後須在共享排空期限內結束；任一工作提早退出視為依賴故障並觸發整體停機，
    /// 超額登錄會回傳錯誤。
    ///
    /// ```
    /// # fn main() -> Result<(), ferrum_http::ServerError> {
    /// let app = ferrum_http::Application::default()
    ///     .maintenance(|mut stop| async move {
    ///         let _ = stop.changed().await;
    ///         Ok(())
    ///     })?
    ///     .maintenance(|mut stop| async move {
    ///         let _ = stop.changed().await;
    ///         Ok(())
    ///     })?;
    /// assert_eq!(app.module_count(), 0);
    /// # Ok(())
    /// # }
    /// ```
    pub fn maintenance<F, Fut>(mut self, work: F) -> Result<Self, ServerError>
    where
        F: FnOnce(tokio::sync::watch::Receiver<()>) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<(), ServerError>> + Send + 'static,
    {
        if self.maintenance.len() >= MAX_MAINTENANCE {
            return Err(ServerError::invalid_route(
                crate::RouteDiagnostic::new(crate::RouteIssue::ComponentCapacityExceeded)
                    .with_field("maintenance"),
            ));
        }
        self.maintenance
            .push(Box::new(move |stop| Box::pin(work(stop))));
        Ok(self)
    }
}
