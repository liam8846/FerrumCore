use axum::{
    body::{Body, to_bytes},
    http::Request,
    response::Response,
};
use ferrum_config::{Loader, Settings, Source};
use ferrum_error::error_code;
use ferrum_kernel::{ModuleDescriptor, Version};
use ferrum_observability::Identifiers;
use ferrum_validation::ValidationErrors;
use serde::Deserialize;

use crate::service::Service;
use crate::{ApiError, Application, Endpoint, HttpMethod, Reply};

pub(crate) const ENABLED: &str = "[modules.demo]\nenabled=true";
pub(crate) const PATH: &str = "/api/v1/echo";

pub(crate) fn settings(raw: &str) -> Settings {
    Loader::default()
        .toml(Source::DefaultFile, raw)
        .expect("有效的 TOML")
        .load()
        .expect("測試設定有效")
}

pub(crate) fn descriptor() -> ModuleDescriptor {
    ModuleDescriptor::new(
        "demo".parse().expect("合法識別"),
        "範例",
        Version::new(1, 0, 0),
        "測試",
    )
    .expect("模組")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    value: u8,
}

pub(crate) fn application() -> Application {
    let route = Endpoint::json(
        HttpMethod::Post,
        "demo.echo",
        PATH,
        |_, input: Input| async move {
            if input.value == 0 {
                return Err(ApiError::from(ValidationErrors::new(
                    "value",
                    error_code!("demo.nonzero"),
                )));
            }
            Ok(Reply::ok(input.value))
        },
    )
    .expect("靜態路由");
    Application::default()
        .register(descriptor(), [route])
        .expect("啟動應用")
}

pub(crate) async fn start(raw: &str) -> Service {
    Service::start(application(), settings(raw))
        .await
        .expect("啟動服務")
}

pub(crate) fn local() -> std::net::IpAddr {
    std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)
}

pub(crate) fn ids() -> Identifiers {
    Identifiers::from_parts(33, [1; 10], [2; 16]).expect("時間與亂數有效")
}

pub(crate) fn probe() -> Request<Body> {
    Request::get("/health/ready")
        .header("host", "localhost")
        .body(Body::empty())
        .expect("健康請求")
}

pub(crate) fn post(body: impl Into<Body>) -> Request<Body> {
    Request::post(PATH)
        .header("host", "localhost")
        .header("content-type", "application/json")
        .body(body.into())
        .expect("建立請求")
}

pub(crate) async fn json(response: Response) -> serde_json::Value {
    let bytes = to_bytes(response.into_body(), 16_384)
        .await
        .expect("回應上限");
    serde_json::from_slice(&bytes).expect("JSON 回應")
}
