use std::collections::hash_map::RandomState;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use ferrum_db_postgres::Database;
use ferrum_http::{
    ApiError, Application, AuthenticationContext, ClientInfo, CookieAuthenticator, CookieName,
    CookieValue, Endpoint, LoginLimit, Principal, ServerError, Settings,
};
use serde::Deserialize;

use crate::{Argon2id, AuthError, PostgresStore};

mod endpoints;
mod token;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    concurrency: usize,
    blocked_sha256: Vec<String>,
}

struct State {
    database: Option<Arc<Database>>,
    decoys: RandomState,
    passwords: Argon2id,
    stats: Arc<SessionStats>,
    name: CookieName,
}

/// 單一服務的認證統計，僅在啟用後建立登入來源桶。
#[derive(Default)]
pub struct SessionStats {
    login: std::sync::OnceLock<LoginLimit>,
    cleanup: crate::CleanupStats,
    busy: std::sync::atomic::AtomicU64,
}

impl SessionStats {
    /// 取得登入限流統計，啟用前或尚未接受登入時為空。
    pub fn login(&self) -> Option<&ferrum_http::RateLimitStats> {
        self.login.get().map(LoginLimit::stats)
    }

    /// 取得背景清理統計。
    pub fn cleanup(&self) -> &crate::CleanupStats {
        &self.cleanup
    }

    /// 密碼驗證工作容量不足的總次數。
    pub fn verification_busy(&self) -> u64 {
        self.busy.load(std::sync::atomic::Ordering::Relaxed)
    }
}

/// 選配的 PostgreSQL 工作階段端點，只有啟用認證模組才初始化。
pub struct SessionHttp;

impl SessionHttp {
    /// 啟動時檢查設定與服務池。僅輸出 OpenAPI 時可省略資料庫。
    /// 組裝者另須掛載相同遷移計畫的相容性檢查。
    ///
    /// ```
    /// let app=ferrum_http::Application::default();
    /// assert!(ferrum_module_auth::SessionHttp::attach(app,None).is_ok());
    /// ```
    pub fn attach(
        app: Application,
        database: Option<Arc<Database>>,
    ) -> Result<Application, ServerError> {
        Self::attach_observed(app, database, Arc::default())
    }

    /// 使用呼叫者保留的統計組裝認證端點。設定檢查與 attach 相同。
    ///
    /// ```
    /// assert!(ferrum_module_auth::SessionHttp::attach_observed(Default::default(),None,Default::default()).is_ok());
    /// ```
    pub fn attach_observed(
        app: Application,
        database: Option<Arc<Database>>,
        stats: Arc<SessionStats>,
    ) -> Result<Application, ServerError> {
        app.configure(move |app, settings, document| {
            install(app, settings, database, document, stats, |_| Ok(()))
        })
    }

    /// 合併既有契約與已啟用的工作階段端點。重複的驗證器、契約或操作會拒絕啟動。
    ///
    /// ```
    /// let app=ferrum_http::Application::default();
    /// assert!(ferrum_module_auth::SessionHttp::attach_openapi(app,None,Default::default()).is_ok());
    /// ```
    #[cfg(feature = "schema")]
    pub fn attach_openapi(
        app: Application,
        database: Option<Arc<Database>>,
        catalog: ferrum_openapi::Catalog,
    ) -> Result<Application, ServerError> {
        Self::attach_openapi_observed(app, database, catalog, Arc::default())
    }

    /// 組裝端點與契約並共用服務統計。重複契約或驗證器會拒絕啟動。
    ///
    /// ```
    /// assert!(ferrum_module_auth::SessionHttp::attach_openapi_observed(Default::default(),None,Default::default(),Default::default()).is_ok());
    /// ```
    #[cfg(feature = "schema")]
    pub fn attach_openapi_observed(
        app: Application,
        database: Option<Arc<Database>>,
        mut catalog: ferrum_openapi::Catalog,
        stats: Arc<SessionStats>,
    ) -> Result<Application, ServerError> {
        app.configure(move |app, settings, document| {
            let app = install(app, settings, database, document, stats, |routes| {
                endpoints::describe(&mut catalog, routes)
            })?;
            catalog.attach(app)
        })
    }
}

fn install(
    mut app: Application,
    settings: &Settings,
    database: Option<Arc<Database>>,
    document: bool,
    stats: Arc<SessionStats>,
    describe: impl FnOnce(&[Endpoint; 5]) -> Result<(), ServerError>,
) -> Result<Application, ServerError> {
    let module = crate::descriptor()?;
    if !settings.enabled().any(|id| id == module.id()) {
        return Ok(app);
    }
    if !settings.cookies_enabled() || settings.trusted_proxies().is_empty() {
        return Err(ServerError::Dependency);
    }
    let options = settings
        .module_config::<Options>(module.id())?
        .ok_or(ServerError::Dependency)?;
    let blocked = options
        .blocked_sha256
        .iter()
        .map(|s| token::decode(s).ok_or(ServerError::Dependency))
        .collect::<Result<_, _>>()?;
    let passwords =
        Argon2id::new(options.concurrency, blocked).map_err(|_| ServerError::Dependency)?;
    if !document {
        let db = database.clone().ok_or(ServerError::Dependency)?;
        let observer = stats.clone();
        app = app.maintenance(move |mut stop| async move {
            PostgresStore::new(&db)
                .run_observed(
                    async move {
                        let _ = stop.changed().await;
                    },
                    &observer.cleanup,
                )
                .await
                .map_err(|error| ServerError::maintenance_failed(&error))
        })?;
    }
    let state = Arc::new(State {
        database,
        decoys: RandomState::new(),
        passwords,
        stats,
        name: CookieName::new("__Host-session").map_err(|_| {
            ServerError::invalid_route(
                ferrum_http::RouteDiagnostic::new(ferrum_http::RouteIssue::InvalidCookiePolicy)
                    .with_module(module.id().clone())
                    .with_field("cookie_name"),
            )
        })?,
    });
    let routes = endpoints::build(&state)?;
    describe(&routes)?;
    app.cookie_authenticator(Verifier(state))?
        .register(module, routes)
}

fn failure(error: AuthError) -> ApiError {
    match error {
        AuthError::Denied | AuthError::InvalidName => ApiError::unauthorized(),
        AuthError::ResultUnknown => ApiError::from_error(&error),
        _ => ApiError::from_error(&AuthError::Unavailable),
    }
}

impl State {
    fn store(&self) -> Result<PostgresStore<'_>, ApiError> {
        self.database
            .as_deref()
            .map(|database| PostgresStore::with_decoys(database, self.decoys.clone()))
            .ok_or_else(|| failure(AuthError::Unavailable))
    }

    async fn principal(
        &self,
        value: &CookieValue,
        client: ClientInfo,
        deadline: Instant,
        context: Option<&AuthenticationContext>,
    ) -> Result<Principal, ApiError> {
        if !client.is_https() {
            return Err(ApiError::forbidden());
        }
        let digest = token::digest(value).ok_or_else(ApiError::unauthorized)?;
        let store = self.store()?;
        let session = store
            .validate_observed(&digest, deadline, || {
                if let Some(ctx) = context {
                    ctx.mark_mutation(ferrum_error::error_code!("auth.result_unknown"));
                }
            })
            .await
            .map_err(failure)?;
        if let Some(ctx) = context {
            ctx.confirm_mutation();
        }
        let permissions = store
            .permissions(session.owner, deadline)
            .await
            .map_err(failure)?;
        Principal::new(
            session.owner.account.0.to_string(),
            permissions.into_iter().map(|p| p.as_str().to_owned()),
        )
    }
}

struct Verifier(Arc<State>);

impl CookieAuthenticator for Verifier {
    fn authenticate<'a>(
        &'a self,
        value: &'a CookieValue,
        client: ClientInfo,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>> {
        Box::pin(async move {
            let db = self
                .0
                .database
                .as_ref()
                .ok_or_else(|| failure(AuthError::Unavailable))?;
            self.0
                .principal(value, client, db.operation_deadline().into_std(), None)
                .await
        })
    }

    fn authenticate_with_context<'a>(
        &'a self,
        value: &'a CookieValue,
        client: ClientInfo,
        context: AuthenticationContext,
    ) -> Pin<Box<dyn Future<Output = Result<Principal, ApiError>> + Send + 'a>> {
        Box::pin(async move {
            tokio::select! {
                biased;
                ()=context.cancelled()=>Err(failure(AuthError::ResultUnknown)),
                result=self.0.principal(value,client,context.deadline(),Some(&context))=>result,
            }
        })
    }
}
