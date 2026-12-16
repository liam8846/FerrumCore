use axum::body::Body;
use axum::http::Request;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;
use crate::fixtures::{ENABLED, application, ids, local, post, probe, settings};
use crate::service::Service;

fn dependency() -> Check {
    Check {
        id: "db.ready".parse().expect("檢查識別"),
        owner: "db".parse().expect("模組"),
        required: true,
        timeout: Duration::from_secs(1),
        ttl: Duration::from_secs(6),
    }
}

#[test]
fn conflicting_bindings_are_rejected() -> Result<(), ServerError> {
    assert!(application().observe(|_| {})?.observe(|_| {}).is_err());
    assert!(
        application()
            .contract(|_| Ok("first".into()))?
            .contract(|_| Ok("next".into()))
            .is_err()
    );
    assert!(
        application()
            .require(dependency(), || async { true })?
            .require(dependency(), || async { true })
            .is_err()
    );
    let mut optional = dependency();
    optional.required = false;
    assert!(application().require(optional, || async { true }).is_err());
    let mut stale = dependency();
    stale.ttl = stale.timeout;
    assert!(application().require(stale, || async { true }).is_err());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn required_capability_has_a_hard_startup_deadline() -> Result<(), ServerError> {
    let app = application().require(dependency(), std::future::pending)?;
    let start = tokio::time::Instant::now();
    assert!(matches!(
        Service::start(app, settings("")).await,
        Err(ServerError::Dependency)
    ));
    assert_eq!(start.elapsed(), Duration::from_secs(1));
    Ok(())
}

#[tokio::test]
async fn dependency_outage_gates_business_but_not_liveness() -> Result<(), ServerError> {
    let available = Arc::new(AtomicBool::new(true));
    let shared = Arc::clone(&available);
    let app = application().require(dependency(), move || {
        let state = shared.load(Ordering::Acquire);
        async move { state }
    })?;
    let mut service = Service::start(app, settings(ENABLED)).await?;
    let request = || post(r#"{"value":1}"#);
    assert_eq!(
        service
            .gate
            .respond(request(), ids(), local())
            .await
            .status(),
        200
    );
    available.store(false, Ordering::Release);
    assert!(matches!(
        service.reload(settings("")).await,
        Err(ServerError::Dependency)
    ));
    assert_eq!(
        service.gate.respond(probe(), ids(), local()).await.status(),
        503
    );
    assert_eq!(
        service
            .gate
            .respond(request(), ids(), local())
            .await
            .status(),
        503
    );
    let live = Request::get("/health/live")
        .header("host", "localhost")
        .body(Body::empty())
        .expect("存活請求");
    assert_eq!(
        service.gate.respond(live, ids(), local()).await.status(),
        200
    );
    available.store(true, Ordering::Release);
    service.monitors.first().expect("登錄檢查").check().await?;
    assert_eq!(
        service.gate.respond(probe(), ids(), local()).await.status(),
        200
    );
    assert_eq!(
        service
            .gate
            .respond(request(), ids(), local())
            .await
            .status(),
        200
    );
    service.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn cancellation_and_response_each_emit_exactly_one_final_event() {
    let events = Arc::new(StdMutex::new(Vec::new()));
    let sink = Arc::clone(&events);
    let observer: Observer = Arc::new(move |event| sink.lock().expect("事件清單").push(event));
    let timer = Timing::new(&observer, tokio::time::Instant::now());
    tokio::time::advance(Duration::from_millis(7)).await;
    drop(timer);
    Timing::new(&observer, tokio::time::Instant::now()).finish(204);
    assert_eq!(
        *events.lock().expect("事件清單"),
        [
            RequestEvent::Started,
            RequestEvent::Finished {
                status: None,
                elapsed: Duration::from_millis(7)
            },
            RequestEvent::Started,
            RequestEvent::Finished {
                status: Some(204),
                elapsed: Duration::ZERO
            }
        ]
    );
}

#[tokio::test]
async fn multiple_required_dependencies_can_register_and_gate_readiness() -> Result<(), ServerError>
{
    let second_ok = Arc::new(AtomicBool::new(true));
    let shared = Arc::clone(&second_ok);
    let cache = Check {
        id: "cache.ready".parse().expect("檢查識別"),
        owner: "cache".parse().expect("模組"),
        required: true,
        timeout: Duration::from_secs(1),
        ttl: Duration::from_secs(6),
    };
    let app = application()
        .require(dependency(), || async { true })?
        .require(cache, move || {
            let state = shared.load(Ordering::Acquire);
            async move { state }
        })?;
    let mut service = Service::start(app, settings(ENABLED)).await?;
    assert_eq!(
        service.gate.respond(probe(), ids(), local()).await.status(),
        200
    );
    second_ok.store(false, Ordering::Release);
    assert!(matches!(
        service.monitors.get(1).expect("第二個檢查").check().await,
        Err(ServerError::Dependency)
    ));
    assert_eq!(
        service.gate.respond(probe(), ids(), local()).await.status(),
        503
    );
    assert_eq!(
        service
            .gate
            .respond(post(r#"{"value":1}"#), ids(), local())
            .await
            .status(),
        503
    );
    second_ok.store(true, Ordering::Release);
    service.monitors.get(1).expect("第二個檢查").check().await?;
    assert_eq!(
        service.gate.respond(probe(), ids(), local()).await.status(),
        200
    );
    service.shutdown().await
}
