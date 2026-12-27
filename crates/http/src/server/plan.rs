use super::*;

pub(super) struct Prepared {
    pub(super) options: Options,
    pub(super) source: Option<(Arc<Input>, ferrum_config::Settings)>,
    pub(super) end: Instant,
}

/// 單次啟動與停機的時限。先讀取設定，再讓應用組裝資料庫等必要相依，最後使用同一份設定啟動。
/// 呼叫者須在停機期限內依反序釋放資源，包括啟動失敗的路徑。
pub struct ServerPlan {
    started: Instant,
    parent: Instant,
    prepared: Option<Prepared>,
    used: bool,
    drain: Duration,
    pub(super) stop: Option<Instant>,
}

impl ServerPlan {
    /// 以組裝者提供的最晚啟動時間建立一次性計畫。不讀取環境或檔案。
    ///
    /// ```
    /// let mut plan = ferrum_http::ServerPlan::new(std::time::Instant::now());
    /// assert_eq!(plan.shutdown_deadline(), plan.shutdown_deadline());
    /// ```
    pub fn new(parent: std::time::Instant) -> Self {
        Self {
            started: Instant::now(),
            parent: parent.into(),
            prepared: None,
            used: false,
            drain: Duration::from_secs(10),
            stop: None,
        }
    }

    /// 解析命令與設定並回傳所有相依共用的準備截止時間。逾期或重複準備時拒絕。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() {
    /// let mut plan = ferrum_http::ServerPlan::new(std::time::Instant::now());
    /// assert!(plan.prepare().await.is_err());
    /// # }
    /// ```
    pub async fn prepare(&mut self) -> Result<std::time::Instant, ServerError> {
        let options = Options::parse(std::env::args_os().skip(1))?;
        self.load(options).await
    }

    pub(super) async fn load(
        &mut self,
        options: Options,
    ) -> Result<std::time::Instant, ServerError> {
        if self.used || self.stop.is_some() || Instant::now() >= self.parent {
            return Err(ServerError::State);
        }
        self.used = true;
        let mut end = self.parent;
        let source = if options.schema {
            None
        } else {
            let input = Arc::new(Input::local(options.port)?);
            let read_by = end.min(self.started + Duration::from_secs(5));
            let settings = timeout_at(read_by, input.read(read_by))
                .await
                .map_err(|_| ServerError::Unstable)??;
            end = end.min(self.started + settings.prepare_timeout());
            if Instant::now() >= read_by.min(end) {
                return Err(ServerError::Unstable);
            }
            self.drain = settings.drain_timeout();
            Some((input, settings))
        };
        self.prepared = Some(Prepared {
            options,
            source,
            end,
        });
        Ok(end.into_std())
    }

    /// 執行已準備的計畫。未準備、相依失效、重複執行或關閉失敗均回傳錯誤。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() {
    /// let mut plan = ferrum_http::ServerPlan::new(std::time::Instant::now());
    /// assert!(plan.run(ferrum_http::Application::default()).await.is_err());
    /// # }
    /// ```
    pub async fn run(&mut self, application: Application) -> Result<(), ServerError> {
        self.run_until(application, signal()).await
    }

    /// 執行已準備的計畫並由呼叫者提供停機通知。與 [`Self::run`] 共用單次設定快照、啟動與排空期限。
    /// 未準備、重複呼叫、通知失敗或未能排空均回傳錯誤。
    ///
    /// ```
    /// # #[tokio::main(flavor="current_thread")]
    /// # async fn main() {
    /// use ferrum_http::{Application, ServerPlan};
    /// let mut plan = ServerPlan::new(std::time::Instant::now());
    /// assert!(plan.run_until(Application::default(), async { Ok(()) }).await.is_err());
    /// # }
    /// ```
    pub async fn run_until(
        &mut self,
        application: Application,
        shutdown: impl Future<Output = io::Result<()>>,
    ) -> Result<(), ServerError> {
        self.execute(application, None, shutdown).await
    }

    pub(super) async fn execute(
        &mut self,
        application: Application,
        listener: Option<TcpListener>,
        shutdown: impl Future<Output = io::Result<()>>,
    ) -> Result<(), ServerError> {
        let prepared = self.prepared.take().ok_or(ServerError::State)?;
        if self.stop.is_some() || Instant::now() >= prepared.end {
            return Err(ServerError::Dependency);
        }
        let result =
            run_with_options(application, prepared, listener, shutdown, &mut self.stop).await;
        self.shutdown_deadline();
        result
    }

    /// 取得已開始的關閉期限。提前呼叫代表中止啟動，重複取得不延長預算。
    pub fn shutdown_deadline(&mut self) -> std::time::Instant {
        self.stop
            .get_or_insert_with(|| Instant::now() + self.drain)
            .into_std()
    }
}
