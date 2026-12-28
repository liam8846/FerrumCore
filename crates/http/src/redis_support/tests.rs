use super::*;
use crate::fixtures::settings;

#[tokio::test]
async fn inactive_redis_needs_no_secret_or_monitor() -> Result<(), ServerError> {
    let off = settings("[modules.redis]\nenabled=false");
    let on = settings("[modules.redis]\nenabled=true");
    let app = attach(
        Application::default(),
        &off,
        false,
        Instant::now() + Duration::from_secs(2),
    )
    .await?;
    assert!(app.redis.is_none() && app.monitors.is_empty());
    let mut service =
        crate::service::Service::start(Application::default().with_redis(), off.clone()).await?;
    assert!(service.requires_restart(&off, &on));
    assert!(service.requires_restart(&on, &off));
    assert!(matches!(
        service.reload(on.clone()).await,
        Err(ServerError::RestartRequired)
    ));
    service.shutdown().await?;
    assert!(crate::service::check(&app, &on).is_err());
    assert!(
        attach(app, &on, true, Instant::now() + Duration::from_secs(2))
            .await
            .is_err()
    );
    let document = attach(
        Application::default().with_redis(),
        &on,
        true,
        Instant::now() + Duration::from_secs(2),
    )
    .await?;
    assert!(document.redis.is_none() && document.monitors.is_empty());
    assert_eq!(document.module_count(), 1);
    Ok(())
}

#[tokio::test]
async fn policies_require_valid_fields_and_a_registered_login() -> Result<(), ServerError> {
    let initial = settings("[modules.redis]\nenabled=true");
    for option in [
        "unknown=true",
        "source_limit=42",
        "login_limit=true",
        "login_limit=true\n[modules.auth]\nenabled=true",
    ] {
        let invalid = settings(&format!("[modules.redis]\nenabled=true\n{option}"));
        assert!(
            attach(
                Application::default().with_redis(),
                &invalid,
                true,
                Instant::now() + Duration::from_secs(2)
            )
            .await
            .is_err()
        );
    }
    let source = settings("[modules.redis]\nenabled=true\nsource_limit=true");
    let mut service =
        crate::service::Service::start(Application::default().with_redis(), settings("")).await?;
    assert!(service.requires_restart(&initial, &source));
    service.shutdown().await?;
    attach(
        Application::default().with_redis(),
        &source,
        true,
        Instant::now() + Duration::from_secs(2),
    )
    .await?;
    let retired = Distributed {
        client: std::sync::Weak::new(),
        stats: ferrum_redis::RedisStats::default(),
        options: Options {
            source_limit: true,
            login_limit: false,
        },
    };
    assert_eq!(
        retired
            .check(std::net::Ipv4Addr::LOCALHOST.into(), false, Instant::now())
            .await,
        Err(ferrum_redis::RedisError::Unavailable)
    );
    let stats = crate::RateLimitStats::default();
    assert!(stats.redis.set(retired).is_ok());
    assert_eq!(stats.redis_counts(), Some((0, 0)));
    Ok(())
}
