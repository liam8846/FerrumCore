//! 以不可變的設定與路由快照提供本機 HTTP 服務。
//!
//! ```
//! use ferrum_http::Application;
//! let app = Application::default();
//! assert_eq!(app.module_count(), 0);
//! ```
#![forbid(unsafe_code)]

mod admission;
mod auth;
mod context;
mod cookie;
mod endpoint;
mod error;
#[cfg(test)]
mod fixtures;
mod integration;
#[cfg(feature = "jwt")]
mod jwt;
mod metrics_server;
mod policy;
mod problem;
#[cfg(feature = "redis")]
mod redis_support;
mod routes;
mod server;
mod service;
mod source;
#[cfg(feature = "test-support")]
mod testing;

pub use admission::LoginLimit;
pub use auth::SessionRoute;
pub use auth::{
    AsyncAuthenticator, AuthHeaders, AuthRequirement, Authenticator, Principal, authenticator_fn,
};
pub use context::{PathParams, QueryParams, Reply, RequestContext, ResponseHeader, SuccessStatus};
pub use cookie::{
    AuthenticationContext, CookieAuthenticator, CookieName, CookiePolicy, CookieValue,
};
pub use endpoint::{Endpoint, EndpointDraft, HttpMethod};
pub use error::{
    ApiError, ModuleConfigDiagnostic, ModuleConfigIssue, RouteDiagnostic, RouteIssue, ServerError,
};
pub use ferrum_config::{ModuleConfig, Settings};
pub use integration::{RateLimitStats, RequestEvent};
pub use policy::ClientInfo;
pub use routes::{Application, ModuleBundle};
pub use server::{
    ServerPlan, bootstrap, bootstrap_with_plan, run, run_on_ephemeral_port, run_until,
};
#[cfg(feature = "test-support")]
pub use testing::{TestRequest, TestResponse, TestService};
