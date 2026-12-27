use std::collections::BTreeMap;
use std::convert::Infallible;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

use ferrum_config::Settings;
use ferrum_kernel::ModuleId;
use ferrum_runtime::{Budget, Lifecycle, Preparation, Runtime, Selection};
use tokio::time::{Instant, timeout_at};

use crate::ServerError;
use crate::admission::Gate;
use crate::endpoint::Endpoint;
use crate::integration::{Contract, Monitor};
use crate::routes::Authenticators;
use crate::routes::{
    Application, ConfigValidator, HealthState, Routes, TypedConfigLoader, check_auth_coverage,
    check_endpoint_coverage, load_typed_configs, validate_enabled_modules,
};

#[cfg(test)]
mod tests;

struct Stateless;

impl Lifecycle for Stateless {
    type Instance = ();
    type Error = Infallible;

    async fn prepare(&self, _: &ModuleId, _: Preparation<'_, ()>) -> Result<(), Self::Error> {
        Ok(())
    }
    async fn stop(&self, _: &ModuleId, _: &mut ()) -> Result<(), Self::Error> {
        Ok(())
    }
}

fn selection(settings: &Settings) -> Result<Selection, ServerError> {
    let mut selection = Selection::default();
    for module in settings.enabled() {
        selection.enable(module.clone())?;
    }
    Ok(selection)
}

fn budget(settings: &Settings) -> Result<Budget, ServerError> {
    Ok(Budget::new(
        settings.prepare_timeout(),
        settings.drain_timeout(),
        256,
    )?)
}

pub(crate) fn check(application: &Application, settings: &Settings) -> Result<(), ServerError> {
    application.registry.plan(&selection(settings)?)?;
    budget(settings)?;
    #[cfg(feature = "http2")]
    if application.http2 {
        crate::server::h2::check(settings, &application.endpoints)?;
    }
    check_auth_coverage(
        &application.endpoints,
        application.authenticators.headers.is_some(),
    )?;
    check_endpoint_coverage(
        &application.endpoints,
        settings,
        &application.authenticators,
    )?;
    validate_enabled_modules(settings, &application.validators)?;
    load_typed_configs(settings, &application.typed_loaders)?;
    Ok(())
}

pub(crate) struct Service {
    #[cfg(feature = "redis")]
    redis_registered: bool,
    #[cfg(feature = "redis")]
    pub(crate) redis: Option<Arc<ferrum_redis::Redis>>,
    pub(crate) maintenance: Option<crate::integration::Maintenance>,
    runtime: Runtime<Stateless, Routes>,
    endpoints: BTreeMap<ModuleId, Vec<Endpoint>>,
    validators: BTreeMap<ModuleId, ConfigValidator>,
    typed_loaders: BTreeMap<ModuleId, TypedConfigLoader>,
    health: HealthState,
    pub(crate) monitors: Vec<Arc<Monitor>>,
    contract: Option<Contract>,
    authenticators: Authenticators,
    pub(crate) gate: Arc<Gate>,
    version: NonZeroU64,
    pub(crate) prepare_timeout: Duration,
    pub(crate) drain_timeout: Duration,
    pub(crate) shutdown_by: Option<Instant>,
    pub(crate) connection_limit: usize,
}

impl Service {
    #[cfg(test)]
    pub(crate) async fn start(
        application: Application,
        settings: Settings,
    ) -> Result<Self, ServerError> {
        let end = Instant::now() + settings.prepare_timeout();
        Self::start_until(application, settings, end).await
    }

    pub(crate) async fn start_until(
        application: Application,
        settings: Settings,
        end: Instant,
    ) -> Result<Self, ServerError> {
        let runtime = Runtime::new(application.registry, Stateless, budget(&settings)?);
        let capacity = usize::from(settings.max_in_flight().get());
        let connection_limit = capacity + 32;
        #[cfg(feature = "http2")]
        let connection_limit = if application.http2 {
            connection_limit.min(32)
        } else {
            connection_limit
        };
        let gate = Arc::new(Gate::new(
            runtime.reader(),
            capacity,
            &settings,
            application.rate_stats,
            application.namespace,
            application.observer,
            #[cfg(feature = "http2")]
            application.http2,
        ));
        let mut service = Self {
            #[cfg(feature = "redis")]
            redis_registered: application.redis_registered,
            #[cfg(feature = "redis")]
            redis: application.redis,
            maintenance: application.maintenance,
            runtime,
            gate,
            endpoints: application.endpoints,
            validators: application.validators,
            typed_loaders: application.typed_loaders,
            health: application.health,
            monitors: application.monitors,
            contract: application.contract,
            authenticators: application.authenticators,
            version: NonZeroU64::MIN,
            prepare_timeout: settings.prepare_timeout(),
            drain_timeout: settings.drain_timeout(),
            shutdown_by: None,
            connection_limit,
        };
        service.apply(settings, end).await?;
        service.health.with_write(ferrum_health::Health::start)?;
        Ok(service)
    }

    #[cfg(ferrum_reload_measurement)]
    pub(crate) fn published_limits(&self) -> Result<(u64, u32, u32), ServerError> {
        let lease = self.runtime.reader().acquire()?;
        let settings = &lease.data().settings;
        Ok((
            lease.generation().get(),
            settings.per_ip_rate_per_sec(),
            settings.per_ip_burst(),
        ))
    }

    #[cfg(test)]
    pub(crate) async fn reload(&mut self, settings: Settings) -> Result<bool, ServerError> {
        self.reload_from(settings, Instant::now()).await
    }

    pub(crate) async fn reload_from(
        &mut self,
        settings: Settings,
        started: Instant,
    ) -> Result<bool, ServerError> {
        let end = started + self.prepare_timeout.min(settings.prepare_timeout());
        if Instant::now() >= end {
            return Err(ServerError::Dependency);
        }
        timeout_at(end, self.runtime.recover_until(end.into_std()))
            .await
            .map_err(|_| ServerError::Dependency)??;
        {
            let lease = self.runtime.reader().acquire()?;
            let previous = &lease.data().settings;
            let unchanged = previous == &settings;
            if Instant::now() >= end {
                return Err(ServerError::Dependency);
            }
            if unchanged {
                return Ok(false);
            }
            if self.requires_restart(previous, &settings) {
                return Err(ServerError::RestartRequired);
            }
        }
        self.version = self.version.checked_add(1).ok_or(ServerError::State)?;
        self.apply(settings, end).await
    }

    pub(crate) fn requires_restart(&self, previous: &Settings, next: &Settings) -> bool {
        let changed = previous.changes(next);
        #[cfg(feature = "redis")]
        if self.redis_registered && changed.modules.iter().any(|id| id.as_str() == "redis") {
            return true;
        }
        #[cfg(feature = "http2")]
        if (self.gate.http2 || !self.endpoints.keys().any(|id| id.as_str() == "http2"))
            && crate::server::h2::requires_restart(previous, next)
        {
            return true;
        }
        #[cfg(feature = "jwt")]
        if crate::jwt::requires_restart(&self.endpoints, previous, next) {
            return true;
        }
        !changed.restart.is_empty()
    }

    async fn apply(&mut self, settings: Settings, end: Instant) -> Result<bool, ServerError> {
        if Instant::now() >= end {
            return Err(ServerError::Dependency);
        }
        let selection = selection(&settings)?;
        let budget = budget(&settings)?.prepare_before(end.into_std());
        let prepare_timeout = settings.prepare_timeout();
        let drain_timeout = settings.drain_timeout();
        #[cfg(feature = "http2")]
        if self.gate.http2 {
            crate::server::h2::check(&settings, &self.endpoints)?;
        }
        let authenticators = self.authenticators.clone();
        #[cfg(feature = "jwt")]
        let authenticators = if crate::jwt::registered(&self.endpoints) {
            crate::jwt::prepare(authenticators, &settings, end.into_std()).await?
        } else {
            authenticators
        };
        let routes = Routes::build(
            settings,
            &self.health,
            &self.endpoints,
            &self.validators,
            &self.typed_loaders,
            self.contract.as_ref(),
            &authenticators,
        )?;
        for monitor in &self.monitors {
            monitor.check_until(end).await?;
        }
        let outcome = self
            .runtime
            .apply_with(
                self.version,
                &selection,
                &Default::default(),
                budget,
                |_, _| {
                    if tokio::time::Instant::now() >= end {
                        return Err(ferrum_runtime::RuntimeError::Timeout(
                            ferrum_runtime::Phase::Prepare,
                            None,
                        ));
                    }
                    Ok(routes)
                },
            )
            .await?;
        if outcome.published {
            self.prepare_timeout = prepare_timeout;
            self.drain_timeout = drain_timeout;
            self.authenticators = authenticators;
            self.gate.publish_limits()?;
        }
        if let Some(error) = outcome.cleanup_error {
            use ferrum_error::FerrumError;
            ferrum_observability::event("reload.cleanup_pending", Some(error.metadata().code()));
        }
        Ok(outcome.published)
    }

    pub(crate) fn begin_shutdown(&mut self) -> Instant {
        *self.shutdown_by.get_or_insert_with(|| {
            let current = self.runtime.reader().acquire();
            let timeout = current.map_or(self.drain_timeout, |lease| {
                lease.data().settings.drain_timeout()
            });
            Instant::now() + timeout
        })
    }

    pub(crate) async fn shutdown(&mut self) -> Result<(), ServerError> {
        let end = self.begin_shutdown();
        self.health.with_write(ferrum_health::Health::drain)?;
        let stopped = timeout_at(end, self.runtime.shutdown_until(end.into_std())).await;
        #[cfg(feature = "jwt")]
        if let Some(access) = &self.authenticators.jwt {
            access.jobs.drain(end.into_std()).await?;
        }
        stopped.map_err(|_| ServerError::Shutdown)??;
        if Instant::now() >= end {
            return Err(ServerError::Shutdown);
        }
        self.health.with_write(ferrum_health::Health::stop)?;
        Ok(())
    }
}
