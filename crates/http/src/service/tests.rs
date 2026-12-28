use super::*;
use crate::fixtures::{ENABLED, application, ids, local, post, probe, settings, start};

#[tokio::test]
async fn unrelated_modules_keep_their_own_activation_and_reload_contract() -> Result<(), ServerError>
{
    use ferrum_kernel::{ModuleDescriptor, Version};
    let mut app = Application::default();
    let mut raw = String::new();
    for name in ["jwt", "identity", "redis", "http2"] {
        let descriptor =
            ModuleDescriptor::new(name.parse()?, name, Version::new(1, 0, 0), "自訂模組")?;
        app = app.register(descriptor, [])?;
        raw.push_str(&format!("[modules.{name}]\nenabled=true\nvalue=1\n"));
    }
    let on = settings(&raw);
    let off = settings("");
    assert!(off.changes(&on).restart.is_empty());
    #[cfg(feature = "redis")]
    let app = crate::redis_support::attach(app, &on, false, Instant::now().into_std()).await?;
    check(&app, &on)?;
    let mut service = Service::start(app, off.clone()).await?;
    assert!(service.reload(on).await?);
    assert!(
        service
            .reload(settings(&raw.replace("value=1", "value=2")))
            .await?
    );
    assert!(service.reload(off).await?);
    service.shutdown().await
}

#[tokio::test]
async fn contract_and_routes_publish_together_or_reject_the_entire_change()
-> Result<(), ServerError> {
    let app = application().contract(|routes| {
        if routes.is_empty() {
            return Err(ServerError::invalid_route(crate::RouteDiagnostic::new(
                crate::RouteIssue::InvalidContract,
            )));
        }
        let names: Vec<_> = routes.iter().map(|route| route.id()).collect();
        Ok(names.join(","))
    })?;
    let mut service = Service::start(app, settings(ENABLED)).await?;
    let generation = service.runtime.reader().acquire()?.generation();
    assert!(matches!(
        service.reload(settings("")).await,
        Err(ref err)
            if err.route_diagnostic().is_some_and(|d| d.issue() == crate::RouteIssue::InvalidContract)
    ));
    {
        let reader = service.runtime.reader();
        let lease = reader.acquire()?;
        assert_eq!(lease.generation(), generation);
        assert_eq!(lease.data().contract.as_deref(), Some("demo.echo"));
    }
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

#[tokio::test]
async fn invalid_startup_rejects_the_whole_plan() {
    let missing = settings("[modules.unknown]\nenabled=true");
    assert!(check(&application(), &missing).is_err());
    assert!(Service::start(application(), missing).await.is_err());
    assert!(check(&application(), &settings(ENABLED)).is_ok());
}

#[tokio::test]
async fn only_explicit_activation_publishes_routes_and_rejection_keeps_the_old_service() {
    let mut service = start("").await;
    let request = || post(r#"{"value":1}"#);
    assert_eq!(
        service
            .gate
            .respond(request(), ids(), local())
            .await
            .status(),
        404
    );
    assert!(service.reload(settings(ENABLED)).await.expect("啟用"));
    assert!(!service.reload(settings(ENABLED)).await.expect("無變更"));
    let mixed = settings("[http]\nport=8090\n[modules.demo]\nenabled=false");
    assert!(matches!(
        service.reload(mixed).await,
        Err(ServerError::RestartRequired)
    ));
    assert!(
        service
            .reload(settings("[modules.bad]\nenabled=true"))
            .await
            .is_err()
    );
    assert_eq!(
        service
            .gate
            .respond(request(), ids(), local())
            .await
            .status(),
        200
    );
    assert!(service.reload(settings("")).await.expect("停用"));
    assert_eq!(
        service
            .gate
            .respond(request(), ids(), local())
            .await
            .status(),
        404
    );
    service.shutdown().await.expect("停止");
    assert_eq!(
        service.gate.respond(probe(), ids(), local()).await.status(),
        503
    );
}

#[tokio::test(start_paused = true)]
async fn previous_generation_remains_consistent_while_the_new_one_is_visible() {
    let mut service = start(ENABLED).await;
    let reader = service.runtime.reader();
    let mut old = reader.acquire().expect("舊世代");
    let observe = async {
        old.cancelled().await;
        let current = reader.acquire().expect("新世代");
        assert_ne!(old.generation(), current.generation());
        assert_eq!(old.data().settings.enabled().count(), 1);
        assert_eq!(current.data().settings.enabled().count(), 0);
        drop(old);
    };
    let (result, ()) = tokio::join!(service.reload(settings("")), observe);
    assert!(result.expect("切換後排空"));
    service.shutdown().await.expect("無舊世代殘留");
}

fn validate_demo_config<T: for<'de> serde::Deserialize<'de>>(
    section: Option<&ferrum_config::ModuleConfig>,
    is_empty: impl FnOnce(&T) -> bool,
) -> Result<(), ServerError> {
    let Some(section) = section else {
        return Ok(());
    };
    let module = crate::fixtures::descriptor().id().clone();
    let parsed: T = section.deserialize().map_err(|_| {
        ServerError::module_config(crate::ModuleConfigDiagnostic::invalid_document(
            module.clone(),
        ))
    })?;
    if is_empty(&parsed) {
        return Err(ServerError::module_config(
            crate::ModuleConfigDiagnostic::invalid_value(
                module,
                Some("prefix"),
                Some(ferrum_error::error_code!("demo.invalid_prefix")),
            ),
        ));
    }
    Ok(())
}

#[tokio::test]
async fn module_bundle_config_validator_and_hot_reload_update_context_safely()
-> Result<(), ServerError> {
    use crate::auth::AuthRequirement;
    use crate::context::{Reply, RequestContext};
    use crate::fixtures::descriptor;
    use crate::routes::ModuleBundle;

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Cfg {
        prefix: Option<String>,
    }

    let endpoint = Endpoint::post(
        "demo.greet",
        "/api/v1/greet",
        |ctx: RequestContext, name: String| async move {
            let cfg: Option<Cfg> = ctx.module_config()?;
            let prefix = cfg
                .and_then(|c| c.prefix)
                .unwrap_or_else(|| "Hello".to_owned());
            Ok(Reply::ok(format!("{prefix}, {name}")))
        },
    )?
    .public();
    assert_eq!(endpoint.auth(), AuthRequirement::Public);
    let bundle = ModuleBundle::new(descriptor(), [endpoint]).with_config_validator(|section| {
        validate_demo_config::<Cfg>(section, |parsed| {
            parsed.prefix.as_deref().is_some_and(str::is_empty)
        })
    });
    let app = Application::default().register_module(bundle)?;
    let mut service = Service::start(app, settings(ENABLED)).await?;
    let call = || {
        axum::http::Request::post("/api/v1/greet")
            .header(axum::http::header::HOST, "localhost")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from("\"Ada\""))
            .expect("建立請求")
    };
    assert_eq!(
        crate::fixtures::json(service.gate.respond(call(), ids(), local()).await).await,
        serde_json::json!("Hello, Ada")
    );
    assert!(
        service
            .reload(settings("[modules.demo]\nenabled=true\nprefix='Hi'"))
            .await?
    );
    assert_eq!(
        crate::fixtures::json(service.gate.respond(call(), ids(), local()).await).await,
        serde_json::json!("Hi, Ada")
    );
    assert!(matches!(
        service
            .reload(settings("[modules.demo]\nenabled=true\nprefix=''"))
            .await,
        Err(ref err)
            if err.module_config_diagnostic().is_some_and(|d| {
                d.issue() == crate::ModuleConfigIssue::InvalidValue && d.field() == Some("prefix")
            })
    ));
    assert_eq!(
        crate::fixtures::json(service.gate.respond(call(), ids(), local()).await).await,
        serde_json::json!("Hi, Ada")
    );
    service.shutdown().await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct CachedDemoCfg {
    prefix: Option<String>,
}

fn load_cached_demo_cfg(
    section: Option<&ferrum_config::ModuleConfig>,
    loads: &std::sync::atomic::AtomicUsize,
) -> Result<CachedDemoCfg, ServerError> {
    loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let Some(section) = section else {
        return Ok(CachedDemoCfg { prefix: None });
    };
    let module = crate::fixtures::descriptor().id().clone();
    let parsed: CachedDemoCfg = section.deserialize().map_err(|_| {
        ServerError::module_config(crate::ModuleConfigDiagnostic::invalid_document(
            module.clone(),
        ))
    })?;
    if parsed.prefix.as_deref().is_some_and(str::is_empty) {
        return Err(ServerError::module_config(
            crate::ModuleConfigDiagnostic::invalid_value(
                module,
                Some("prefix"),
                Some(ferrum_error::error_code!("demo.invalid_prefix")),
            ),
        ));
    }
    Ok(parsed)
}

#[tokio::test]
async fn typed_module_config_caches_per_generation_and_rolls_back_on_reload_error()
-> Result<(), ServerError> {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use crate::context::{Reply, RequestContext};
    use crate::fixtures::descriptor;
    use crate::routes::ModuleBundle;

    let loads = Arc::new(AtomicUsize::new(0));
    let app_for = |counter: Arc<AtomicUsize>| -> Result<Application, ServerError> {
        let endpoint = Endpoint::post(
            "demo.greet",
            "/api/v1/greet",
            |ctx: RequestContext, name: String| async move {
                assert!(ctx.typed_config::<u64>().is_none());
                let prefix = ctx
                    .typed_config::<CachedDemoCfg>()
                    .and_then(|cfg| cfg.prefix.as_deref())
                    .unwrap_or("Hello");
                Ok(Reply::ok(format!("{prefix}, {name}")))
            },
        )?
        .public();
        let bundle = ModuleBundle::new(descriptor(), [endpoint])
            .with_typed_config(move |section| load_cached_demo_cfg(section, &counter));
        Application::default().register_module(bundle)
    };
    let invalid = settings("[modules.demo]\nenabled=true\nprefix=''");
    let check_loads = Arc::new(AtomicUsize::new(0));
    assert!(matches!(
        check(&app_for(Arc::clone(&check_loads))?, &invalid),
        Err(ref err)
            if err.module_config_diagnostic().is_some_and(|d| {
                d.issue() == crate::ModuleConfigIssue::InvalidValue && d.field() == Some("prefix")
            })
    ));
    assert_eq!(check_loads.load(Ordering::SeqCst), 1);

    let mut service = Service::start(
        app_for(Arc::clone(&loads))?,
        settings("[modules.demo]\nenabled=true\nprefix='Hi'"),
    )
    .await?;
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    let call = || {
        axum::http::Request::post("/api/v1/greet")
            .header(axum::http::header::HOST, "localhost")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from("\"Ada\""))
            .expect("建立請求")
    };
    for _ in 0..3 {
        assert_eq!(
            crate::fixtures::json(service.gate.respond(call(), ids(), local()).await).await,
            serde_json::json!("Hi, Ada")
        );
    }
    assert_eq!(loads.load(Ordering::SeqCst), 1);
    assert!(
        service
            .reload(settings("[modules.demo]\nenabled=true\nprefix='Hey'"))
            .await?
    );
    assert_eq!(loads.load(Ordering::SeqCst), 2);
    assert_eq!(
        crate::fixtures::json(service.gate.respond(call(), ids(), local()).await).await,
        serde_json::json!("Hey, Ada")
    );
    assert!(matches!(
        service.reload(invalid).await,
        Err(ref err)
            if err.module_config_diagnostic().is_some_and(|d| {
                d.issue() == crate::ModuleConfigIssue::InvalidValue && d.field() == Some("prefix")
            })
    ));
    assert_eq!(loads.load(Ordering::SeqCst), 3);
    assert_eq!(
        crate::fixtures::json(service.gate.respond(call(), ids(), local()).await).await,
        serde_json::json!("Hey, Ada")
    );
    service.shutdown().await
}

#[tokio::test(start_paused = true)]
async fn parent_deadline_limits_the_grace_period_before_lease_cancellation()
-> Result<(), ServerError> {
    let mut service = start("runtime.drain_timeout='240ms'").await;
    let mut lease = service.runtime.reader().acquire()?;
    let end = service.begin_shutdown();
    tokio::time::advance(Duration::from_millis(180)).await;
    let now = Instant::now();
    let release = async move {
        lease.cancelled().await;
        drop(lease);
        Instant::now()
    };
    let (stopped, when) = timeout_at(end, async { tokio::join!(service.shutdown(), release) })
        .await
        .expect("期限內必須發出取消並釋放租約");
    stopped?;
    assert_eq!(when, now + Duration::from_millis(30));
    assert!(Instant::now() < end);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn recovery_uses_the_remaining_prepare_budget_after_an_interrupted_drain()
-> Result<(), ServerError> {
    let limits = "runtime.drain_timeout='240ms'\nruntime.prepare_timeout='60ms'";
    let mut service = start(limits).await;
    let mut old = service.runtime.reader().acquire()?;
    let next = settings(&format!("{limits}\n{ENABLED}"));
    assert!(
        timeout_at(Instant::now(), service.reload(next.clone()))
            .await
            .is_err()
    );
    let published = service.runtime.reader().acquire()?.generation();
    assert_ne!(old.generation(), published);
    let now = Instant::now();
    let end = now + Duration::from_millis(60);
    let release = async move {
        old.cancelled().await;
        drop(old);
        Instant::now()
    };
    let (result, when) = timeout_at(end, async {
        tokio::join!(service.reload_from(next, now), release)
    })
    .await
    .expect("回收前一代時必須在這次準備期限內通知取消");
    assert!(!result?);
    assert_eq!(when, now + Duration::from_millis(30));
    assert_eq!(service.runtime.reader().acquire()?.generation(), published);
    service.shutdown().await
}
