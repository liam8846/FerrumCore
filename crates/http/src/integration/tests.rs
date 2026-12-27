use axum::body::Body;
use axum::http::Request;
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, Ordering};

use super::*;

#[tokio::test(start_paused = true)]
async fn a_live_monitor_timeout_records_failure_then_recovery() -> Result<(), ServerError> {
    let stalled = Arc::new(AtomicBool::new(false));
    let value = stalled.clone();
    let app = application().require(dependency(), move || {
        let delayed = value.load(Ordering::Acquire);
        async move {
            if delayed {
                return std::future::pending().await;
            }
            true
        }
    })?;
    let mut service = Service::start(app, settings(ENABLED)).await?;
    let monitor = service.monitors.first().expect("必要檢查");
    for (delay, status) in [(false, 200), (true, 503), (false, 200)] {
        stalled.store(delay, Ordering::Release);
        assert_eq!(monitor.check().await.is_err(), delay);
        assert_eq!(
            service.gate.respond(probe(), ids(), local()).await.status(),
            status
        );
    }
    service.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn serial_wait_consumes_the_parent_budget_before_observation() -> Result<(), ServerError> {
    let called = Arc::new(AtomicBool::new(false));
    let count = called.clone();
    let app = application().require_until(dependency(), move |_| {
        count.store(true, Ordering::Release);
        async { true }
    })?;
    let check = app.monitors.first().expect("必要相依已註冊");
    let guard = check.serial.lock().await;
    let started = Clock::now();
    let end = started + Duration::from_millis(70);
    assert!(matches!(
        check.check_until(end).await,
        Err(ServerError::Dependency)
    ));
    assert_eq!(Clock::now(), end);
    drop(guard);
    assert!(check.check_until(end).await.is_err());
    assert!(!called.load(Ordering::Acquire));
    check.check().await?;
    assert!(called.load(Ordering::Acquire));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn startup_and_reload_share_time_already_spent_on_files() -> Result<(), ServerError> {
    let slow = || async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        true
    };
    let start = Clock::now();
    let app = application().require(dependency(), slow)?;
    let end = start + Duration::from_millis(120);
    assert!(matches!(
        Service::start_until(app, settings(ENABLED), end).await,
        Err(ServerError::Dependency)
    ));
    assert_eq!(Clock::now(), end);
    let app = application().require(dependency(), slow)?;
    let mut service = Service::start(app, settings(ENABLED)).await?;
    let started = Clock::now();
    tokio::time::advance(Duration::from_millis(800)).await;
    let next = settings("runtime.prepare_timeout='1s'");
    assert!(matches!(
        service.reload_from(next, started).await,
        Err(ServerError::Dependency)
    ));
    assert_eq!(started.elapsed(), Duration::from_secs(1));
    assert_eq!(
        service
            .gate
            .respond(post(r#"{"value":2}"#), ids(), local())
            .await
            .status(),
        200
    );
    service.shutdown().await
}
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

#[tokio::test(start_paused = true)]
async fn checks_share_one_prepare_deadline_and_keep_previous_routes() -> Result<(), ServerError> {
    let slow = || async {
        tokio::time::sleep(Duration::from_millis(700)).await;
        true
    };
    let mut second = dependency();
    second.id = "second.ready".parse()?;
    let app = application()
        .require(dependency(), slow)?
        .require(second, slow)?;
    let mut service = Service::start(app, settings(ENABLED)).await?;
    let start = tokio::time::Instant::now();
    let candidate = settings("[runtime]\nprepare_timeout='1s'");
    assert!(matches!(
        service.reload(candidate).await,
        Err(ServerError::Dependency)
    ));
    assert_eq!(start.elapsed(), Duration::from_secs(1));
    assert_eq!(
        service
            .gate
            .respond(post(r#"{"value":2}"#), ids(), local())
            .await
            .status(),
        200
    );
    service.shutdown().await
}

#[test]
fn multiple_configurers_and_maintenance_respect_capacity_limits() -> Result<(), ServerError> {
    let mut app = application();
    for _ in 0..MAX_CONFIGURERS {
        app = app.configure(|app, _, _| Ok(app))?;
    }
    let overflow = app
        .configure(|app, _, _| Ok(app))
        .err()
        .expect("超過組態器上限應拒絕");
    let diag = overflow.route_diagnostic().expect("須攜帶路由診斷");
    assert_eq!(diag.issue(), crate::RouteIssue::ComponentCapacityExceeded);
    assert_eq!(diag.field(), Some("configure"));

    let mut app = application();
    for _ in 0..MAX_MAINTENANCE {
        app = app.maintenance(|mut stop| async move {
            let _ = stop.changed().await;
            Ok(())
        })?;
    }
    let overflow = app
        .maintenance(|mut stop| async move {
            let _ = stop.changed().await;
            Ok(())
        })
        .err()
        .expect("超過維護工作上限應拒絕");
    let diag = overflow.route_diagnostic().expect("須攜帶路由診斷");
    assert_eq!(diag.issue(), crate::RouteIssue::ComponentCapacityExceeded);
    assert_eq!(diag.field(), Some("maintenance"));
    Ok(())
}
