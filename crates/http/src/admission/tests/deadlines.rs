use crate::fixtures::{ENABLED, PATH, descriptor, ids, json, local, post, settings};
use crate::service::Service;
use crate::{
    Application, AuthHeaders, ClientInfo, Endpoint, HttpMethod, Principal, Reply, ServerError,
};
use axum::body::Body;
use axum::http::header;
use hyper::body::{Bytes, Frame};
use std::pin::Pin;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::task::{Context, Poll, ready};
use std::time::Duration;
use tokio::time::{Instant, Sleep, sleep_until};

const LIMIT: Duration = Duration::from_millis(150);

async fn application(app: Application, route: Endpoint) -> Result<Service, ServerError> {
    let cfg = settings(&format!("runtime.request_timeout='150ms'\n{ENABLED}"));
    Service::start(app.register(descriptor(), [route])?, cfg).await
}

async fn late_result(write: bool) -> Result<(), ServerError> {
    let route = Endpoint::json(
        HttpMethod::Post,
        "demo.late",
        PATH,
        move |ctx, _: serde_json::Value| async move {
            if write {
                ctx.mark_mutation(ferrum_error::error_code!("demo.result_unknown"));
            }
            tokio::time::sleep(LIMIT).await;
            Ok(Reply::ok(true))
        },
    )?;
    let mut service = application(Application::default(), route).await?;
    let start = Instant::now();
    let response = service.gate.respond(post("{}"), ids(), local()).await;
    let (status, code) = if write {
        (503, "demo.result_unknown")
    } else {
        (504, "http.timeout")
    };
    assert!(Instant::now() >= start + LIMIT);
    assert_eq!(response.status(), status);
    assert!(!response.headers().contains_key(header::RETRY_AFTER));
    assert_eq!(
        json(response).await.get("code"),
        Some(&serde_json::json!(code))
    );
    service.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn ready_read_response_cannot_win_at_the_deadline() -> Result<(), ServerError> {
    late_result(false).await
}

#[tokio::test(start_paused = true)]
async fn ready_write_response_cannot_clear_uncertainty_at_the_deadline() -> Result<(), ServerError>
{
    late_result(true).await
}

struct LateBody(Option<Pin<Box<Sleep>>>);

impl hyper::body::Body for LateBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        let Some(wait) = &mut self.0 else {
            return Poll::Ready(None);
        };
        ready!(wait.as_mut().poll(cx));
        self.0 = None;
        Poll::Ready(Some(Ok(Frame::data(Bytes::from_static(b"{}")))))
    }
}

async fn late_input(authentication: bool) -> Result<(), ServerError> {
    let entered = Arc::new(AtomicBool::new(false));
    let called = entered.clone();
    let endpoint = Endpoint::json(
        HttpMethod::Post,
        "demo.write",
        PATH,
        move |_, _: serde_json::Value| {
            let called = called.clone();
            async move {
                called.store(true, Ordering::Relaxed);
                Ok(Reply::ok(true))
            }
        },
    )?;
    let (app, route) = if authentication {
        let auth = crate::authenticator_fn(|_: AuthHeaders, _: ClientInfo| async {
            tokio::time::sleep(LIMIT).await;
            Principal::new("actor", ["demo.write".to_owned()])
        });
        (
            Application::default().authenticator(auth)?,
            endpoint.require_scope("demo.write")?,
        )
    } else {
        (Application::default(), endpoint)
    };
    let mut service = application(app, route).await?;
    let mut request = post("{}");
    let end = Instant::now() + LIMIT;
    if !authentication {
        *request.body_mut() = Body::new(LateBody(Some(Box::pin(sleep_until(end)))));
    }
    let response = service.gate.respond(request, ids(), local()).await;
    assert!(Instant::now() >= end);
    assert!(!entered.load(Ordering::Relaxed), "逾期後仍呼叫處理器");
    assert_eq!(response.status(), 504);
    assert_eq!(
        json(response).await.get("code"),
        Some(&serde_json::json!("http.timeout"))
    );
    service.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn late_authentication_cannot_start_the_handler() -> Result<(), ServerError> {
    late_input(true).await
}

#[tokio::test(start_paused = true)]
async fn late_body_cannot_start_the_handler() -> Result<(), ServerError> {
    late_input(false).await
}
