use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::body::Body;
use axum::http::Request;
use ferrum_kernel::{ModuleDescriptor, Version};

use super::*;
use crate::{Endpoint, Reply, RouteIssue};

fn test_input() -> Arc<Input> {
    Arc::new(Input {
        jobs: ferrum_runtime::Blocking::new(4).expect("監看工作上限"),
        file: "config/default.toml".into(),
        environment: vec![],
        port: None,
    })
}

fn register_module_with_maintenance(
    app: Application,
    name: &'static str,
    endpoint_id: &'static str,
    path: &'static str,
    drained: Arc<AtomicBool>,
) -> Result<Application, ServerError> {
    let descriptor =
        ModuleDescriptor::new(name.parse()?, name, Version::new(1, 0, 0), "多模組組裝測試")?;
    let endpoint = Endpoint::get(
        endpoint_id,
        path,
        move |_| async move { Ok(Reply::ok(name)) },
    )?
    .public();
    app.register(descriptor, [endpoint])?
        .maintenance(move |mut stop| async move {
            let _ = stop.changed().await;
            drained.store(true, Ordering::Release);
            Ok(())
        })
}

struct AbortSignal(Option<oneshot::Sender<()>>);

impl Drop for AbortSignal {
    fn drop(&mut self) {
        if let Some(sender) = self.0.take() {
            let _ = sender.send(());
        }
    }
}

#[tokio::test]
async fn multiple_configurers_run_in_registration_order_and_assemble_modules()
-> Result<(), ServerError> {
    let order = Arc::new(StdMutex::new(Vec::new()));
    let alpha_drained = Arc::new(AtomicBool::new(false));
    let beta_drained = Arc::new(AtomicBool::new(false));
    let alpha_order = Arc::clone(&order);
    let beta_order = Arc::clone(&order);
    let alpha_flag = Arc::clone(&alpha_drained);
    let beta_flag = Arc::clone(&beta_drained);
    let app = Application::default()
        .configure(move |app, _, _| {
            alpha_order.lock().expect("順序紀錄").push("alpha");
            register_module_with_maintenance(
                app,
                "alpha",
                "alpha.ping",
                "/api/v1/alpha",
                alpha_flag,
            )
        })?
        .configure(move |app, _, _| {
            beta_order.lock().expect("順序紀錄").push("beta");
            register_module_with_maintenance(app, "beta", "beta.ping", "/api/v1/beta", beta_flag)
        })?;
    let settings =
        fixtures::settings("[modules.alpha]\nenabled=true\n[modules.beta]\nenabled=true");
    let assembled = assemble(
        app,
        &settings,
        &Options::default(),
        Instant::now() + Duration::from_secs(5),
    )
    .await?;
    assert_eq!(*order.lock().expect("順序紀錄"), ["alpha", "beta"]);
    assert_eq!(assembled.module_count(), 2);
    let mut service = Service::start(assembled, settings).await?;
    for path in ["/api/v1/alpha", "/api/v1/beta"] {
        let request = Request::get(path)
            .header("host", "localhost")
            .body(Body::empty())
            .expect("模組請求");
        assert_eq!(
            service
                .gate
                .respond(request, fixtures::ids(), fixtures::local())
                .await
                .status(),
            200
        );
    }
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    serve(listener, true, &mut service, test_input(), None, async {
        Ok(())
    })
    .await?;
    assert!(alpha_drained.load(Ordering::Acquire));
    assert!(beta_drained.load(Ordering::Acquire));
    Ok(())
}

#[tokio::test]
async fn nested_configure_inside_callback_is_rejected() {
    let app = Application::default()
        .configure(|app, _, _| app.configure(|inner, _, _| Ok(inner)))
        .expect("初始組態器");
    let err = assemble(
        app,
        &fixtures::settings(""),
        &Options::default(),
        Instant::now() + Duration::from_secs(5),
    )
    .await
    .err()
    .expect("巢狀組態器須被拒絕");
    let diag = err.route_diagnostic().expect("須攜帶路由診斷");
    assert_eq!(diag.issue(), RouteIssue::NestedConfigure);
    assert_eq!(diag.field(), Some("configure"));
}

#[tokio::test]
async fn multiple_maintenance_tasks_drain_gracefully_on_shutdown() -> Result<(), ServerError> {
    let first_flag = Arc::new(AtomicBool::new(false));
    let second_flag = Arc::new(AtomicBool::new(false));
    let third_flag = Arc::new(AtomicBool::new(false));
    let first = Arc::clone(&first_flag);
    let second = Arc::clone(&second_flag);
    let third = Arc::clone(&third_flag);
    let app = fixtures::application()
        .configure(move |app, _, _| {
            app.maintenance(move |mut stop| async move {
                let _ = stop.changed().await;
                first.store(true, Ordering::Release);
                Ok(())
            })
        })?
        .maintenance(move |mut stop| async move {
            let _ = stop.changed().await;
            second.store(true, Ordering::Release);
            Ok(())
        })?
        .maintenance(move |mut stop| async move {
            let _ = stop.changed().await;
            third.store(true, Ordering::Release);
            Ok(())
        })?;
    let settings = fixtures::settings(ENABLED);
    let assembled = assemble(
        app,
        &settings,
        &Options::default(),
        Instant::now() + Duration::from_secs(5),
    )
    .await?;
    let mut service = Service::start(assembled, settings).await?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    serve(listener, true, &mut service, test_input(), None, async {
        Ok(())
    })
    .await?;
    for flag in [&first_flag, &second_flag, &third_flag] {
        assert!(flag.load(Ordering::Acquire));
    }
    Ok(())
}

#[tokio::test]
async fn early_exit_of_one_maintenance_task_triggers_graceful_shutdown_of_others()
-> Result<(), ServerError> {
    for early_ok in [false, true] {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
        let (peer_tx, peer_rx) = oneshot::channel();
        let app = fixtures::application()
            .maintenance(move |_| async move {
                tokio::time::sleep(Duration::from_millis(10)).await;
                if early_ok {
                    Ok(())
                } else {
                    Err(ServerError::Dependency)
                }
            })?
            .maintenance(move |mut stop| async move {
                let _ = stop.changed().await;
                peer_tx.send(()).map_err(|_| ServerError::State)
            })?;
        let mut service = Service::start(app, fixtures::settings(ENABLED)).await?;
        let result = serve(
            listener,
            true,
            &mut service,
            test_input(),
            None,
            std::future::pending(),
        )
        .await;
        assert!(matches!(result, Err(ServerError::Dependency)));
        peer_rx.await.map_err(|_| ServerError::State)?;
    }
    Ok(())
}

#[tokio::test]
async fn maintenance_drain_timeout_aborts_remaining_tasks_and_returns_shutdown_error()
-> Result<(), ServerError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let finished = Arc::new(AtomicBool::new(false));
    let done_flag = Arc::clone(&finished);
    let (aborted_tx, aborted_rx) = oneshot::channel();
    let app = fixtures::application()
        .maintenance(move |mut stop| async move {
            let _ = stop.changed().await;
            done_flag.store(true, Ordering::Release);
            Ok(())
        })?
        .maintenance(move |mut stop| async move {
            let _guard = AbortSignal(Some(aborted_tx));
            let _ = stop.changed().await;
            std::future::pending::<Result<(), ServerError>>().await
        })?;
    let settings =
        fixtures::settings("[modules.demo]\nenabled=true\n[runtime]\ndrain_timeout='60ms'");
    let mut service = Service::start(app, settings).await?;
    let result = serve(listener, true, &mut service, test_input(), None, async {
        Ok(())
    })
    .await;
    assert!(matches!(result, Err(ServerError::Shutdown)));
    assert!(finished.load(Ordering::Acquire));
    timeout(Duration::from_secs(1), aborted_rx)
        .await
        .map_err(|_| ServerError::State)?
        .map_err(|_| ServerError::State)?;
    Ok(())
}

#[tokio::test]
async fn maintenance_error_during_drain_still_waits_for_peer_tasks_and_propagates_error()
-> Result<(), ServerError> {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await?;
    let peer_finished = Arc::new(AtomicBool::new(false));
    let peer_flag = Arc::clone(&peer_finished);
    let app = fixtures::application()
        .maintenance(move |mut stop| async move {
            let _ = stop.changed().await;
            Err(ServerError::Dependency)
        })?
        .maintenance(move |mut stop| async move {
            let _ = stop.changed().await;
            tokio::time::sleep(Duration::from_millis(20)).await;
            peer_flag.store(true, Ordering::Release);
            Ok(())
        })?;
    let settings =
        fixtures::settings("[modules.demo]\nenabled=true\n[runtime]\ndrain_timeout='2s'");
    let mut service = Service::start(app, settings).await?;
    let result = serve(listener, true, &mut service, test_input(), None, async {
        Ok(())
    })
    .await;
    assert!(matches!(result, Err(ServerError::Dependency)));
    assert!(peer_finished.load(Ordering::Acquire));
    Ok(())
}
