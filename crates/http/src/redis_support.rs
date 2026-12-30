use std::sync::Arc;
use std::time::{Duration, Instant};

use ferrum_config::Settings;
use ferrum_health::Check;
use ferrum_kernel::{ModuleDescriptor, ModuleId, Version};
use ferrum_redis::Redis;

use crate::{Application, ServerError};

#[derive(Clone, Copy, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Options {
    source_limit: bool,
    login_limit: bool,
}

impl Options {
    async fn ready(self, client: &Redis, end: Instant) -> Result<(), ferrum_redis::RedisError> {
        client.probe(end).await?;
        if self.source_limit {
            client.check_quota(ferrum_redis::Quota::Source, end).await?;
        }
        if self.login_limit {
            client.check_quota(ferrum_redis::Quota::Login, end).await?;
        }
        Ok(())
    }
}

pub(crate) struct Distributed {
    pub(crate) client: std::sync::Weak<Redis>,
    pub(crate) stats: ferrum_redis::RedisStats,
    options: Options,
}

impl Distributed {
    pub(crate) async fn check(
        &self,
        ip: std::net::IpAddr,
        login: bool,
        end: Instant,
    ) -> Result<bool, ferrum_redis::RedisError> {
        use ferrum_redis::{Quota, RedisError};
        let client = self.client.upgrade().ok_or(RedisError::Unavailable)?;
        let source = crate::policy::source_identity(ip);
        if self.options.source_limit && !client.admit(Quota::Source, source, end).await? {
            return Ok(false);
        }
        if login && self.options.login_limit {
            return client.admit(Quota::Login, source, end).await;
        }
        Ok(true)
    }
}

fn has_login(app: &Application, settings: &Settings) -> bool {
    let contract = crate::SessionRoute::Login.contract();
    settings
        .enabled()
        .filter(|id| id.as_str() == "auth")
        .any(|id| {
            app.endpoints.get(id).is_some_and(|routes| {
                routes
                    .iter()
                    .any(|route| (route.method(), route.id(), route.path()) == contract)
            })
        })
}

impl Application {
    /// 允許啟動時依 modules.redis.enabled 建立必要連線，登錄本身不讀秘密或啟動工作。
    ///
    /// ```
    /// let app = ferrum_http::Application::default().with_redis();
    /// assert_eq!(app.module_count(), 0);
    /// ```
    pub fn with_redis(mut self) -> Self {
        self.redis_registered = true;
        self
    }
}

pub(super) async fn attach(
    mut app: Application,
    settings: &Settings,
    document: bool,
    end: Instant,
) -> Result<Application, ServerError> {
    let id: ModuleId = "redis".parse()?;
    if !settings.enabled().any(|active| active == &id) {
        return Ok(app);
    }
    if !app.redis_registered {
        if app.endpoints.contains_key(&id) {
            return Ok(app);
        }
        return Err(ServerError::Dependency);
    }
    let options = settings.module_config::<Options>(&id)?.unwrap_or_default();
    if options.login_limit && !has_login(&app, settings) {
        return Err(ServerError::Argument);
    }
    app = app.register(
        ModuleDescriptor::new(
            id.clone(),
            "Redis",
            Version::new(1, 0, 0),
            "必要的 Redis 連線",
        )?,
        [],
    )?;
    if document {
        return Ok(app);
    }
    let redis = Arc::new(Redis::connect(end).await.map_err(|error| {
        use ferrum_error::FerrumError;
        ferrum_observability::event("redis.failed", Some(error.metadata().code()));
        ServerError::Dependency
    })?);
    app.rate_stats
        .redis
        .set(Distributed {
            client: Arc::downgrade(&redis),
            stats: redis.stats(),
            options,
        })
        .map_err(|_| ServerError::State)?;
    app.redis = Some(redis.clone());
    app.require_until(
        Check {
            id: "redis.ready".parse()?,
            owner: id,
            required: true,
            timeout: Duration::from_secs(2),
            ttl: Duration::from_secs(6),
        },
        move |parent| {
            let redis = redis.clone();
            async move {
                options
                    .ready(&redis, parent.min(Instant::now() + Duration::from_secs(1)))
                    .await
                    .is_ok()
            }
        },
    )
}

#[cfg(test)]
mod tests;
