use super::*;
use crate::fixtures::{ENABLED, application, ids, local, post, probe, settings, start};

#[tokio::test]
async fn contract_and_routes_publish_together_or_reject_the_entire_change()
-> Result<(), ServerError> {
    let app = application().contract(|routes| {
        if routes.is_empty() {
            return Err(ServerError::InvalidRoute);
        }
        let names: Vec<_> = routes.iter().map(|route| route.id()).collect();
        Ok(names.join(","))
    })?;
    let mut service = Service::start(app, settings(ENABLED)).await?;
    let generation = service.runtime.reader().acquire()?.generation();
    assert!(matches!(
        service.reload(settings("")).await,
        Err(ServerError::InvalidRoute)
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

#[tokio::test]
async fn module_bundle_config_validator_and_hot_reload_update_context_safely()
-> Result<(), ServerError> {
    use crate::auth::AuthRequirement;
    use crate::context::{Reply, RequestContext};
    use crate::endpoint::HttpMethod;
    use crate::fixtures::descriptor;
    use crate::routes::ModuleBundle;

    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Cfg {
        prefix: Option<String>,
    }

    let endpoint = Endpoint::public_json_with_context(
        HttpMethod::Post,
        "demo.greet",
        "/api/v1/greet",
        |ctx: RequestContext, name: String| async move {
            let cfg: Option<Cfg> = ctx.module_config()?;
            let prefix = cfg
                .and_then(|c| c.prefix)
                .unwrap_or_else(|| "Hello".to_owned());
            Ok(Reply::ok(format!("{prefix}, {name}")))
        },
    )?;
    assert_eq!(endpoint.auth(), AuthRequirement::Public);
    let bundle = ModuleBundle::new(descriptor(), [endpoint]).with_config_validator(|section| {
        let Some(section) = section else {
            return Ok(());
        };
        let parsed: Cfg = section
            .deserialize()
            .map_err(|_| ServerError::InvalidRoute)?;
        if parsed.prefix.as_deref().is_some_and(str::is_empty) {
            return Err(ServerError::InvalidRoute);
        }
        Ok(())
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
        Err(ServerError::InvalidRoute)
    ));
    assert_eq!(
        crate::fixtures::json(service.gate.respond(call(), ids(), local()).await).await,
        serde_json::json!("Hi, Ada")
    );
    service.shutdown().await
}
