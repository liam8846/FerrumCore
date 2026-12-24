use std::collections::BTreeMap;
use std::convert::Infallible;
use std::num::NonZeroU64;
use std::sync::Arc;
use std::time::Duration;

use ferrum_config::Settings;
use ferrum_kernel::ModuleId;
use ferrum_runtime::{Budget, Lifecycle, Preparation, Runtime, Selection};

use crate::ServerError;
use crate::admission::Gate;
use crate::endpoint::Endpoint;
use crate::integration::{Contract, Monitor};
use crate::routes::Authenticators;
use crate::routes::{
    Application, ConfigValidator, HealthState, Routes, check_auth_coverage,
    check_endpoint_coverage, validate_enabled_modules,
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
    Ok(())
}

pub(crate) struct Service {
    pub(crate) maintenance: Option<crate::integration::Maintenance>,
    runtime: Runtime<Stateless, Routes>,
    endpoints: BTreeMap<ModuleId, Vec<Endpoint>>,
    validators: BTreeMap<ModuleId, ConfigValidator>,
    health: HealthState,
    pub(crate) monitors: Vec<Arc<Monitor>>,
    contract: Option<Contract>,
    authenticators: Authenticators,
    pub(crate) gate: Arc<Gate>,
    version: NonZeroU64,
    pub(crate) drain_timeout: Duration,
    pub(crate) connection_limit: usize,
}

impl Service {
    pub(crate) async fn start(
        application: Application,
        settings: Settings,
    ) -> Result<Self, ServerError> {
        let runtime = Runtime::new(application.registry, Stateless, budget(&settings)?);
        let capacity = usize::from(settings.max_in_flight().get());
        let gate = Arc::new(Gate::new(
            runtime.reader(),
            capacity,
            &settings,
            application.rate_stats,
            application.namespace,
            application.observer,
        ));
        let mut service = Self {
            maintenance: application.maintenance,
            runtime,
            gate,
            endpoints: application.endpoints,
            validators: application.validators,
            health: application.health,
            monitors: application.monitors,
            contract: application.contract,
            authenticators: application.authenticators,
            version: NonZeroU64::MIN,
            drain_timeout: settings.drain_timeout(),
            connection_limit: capacity + 32,
        };
        service.apply(settings).await?;
        service
            .health
            .write()
            .map_err(|_| ServerError::State)?
            .start();
        Ok(service)
    }

    pub(crate) async fn reload(&mut self, settings: Settings) -> Result<bool, ServerError> {
        self.runtime.recover().await?;
        {
            let lease = self.runtime.reader().acquire()?;
            let previous = &lease.data().settings;
            if previous == &settings {
                return Ok(false);
            }
            if !previous.changes(&settings).restart.is_empty() {
                return Err(ServerError::RestartRequired);
            }
        }
        self.version = self.version.checked_add(1).ok_or(ServerError::State)?;
        self.apply(settings).await
    }

    async fn apply(&mut self, settings: Settings) -> Result<bool, ServerError> {
        let selection = selection(&settings)?;
        let budget = budget(&settings)?;
        let drain_timeout = settings.drain_timeout();
        let prepare_timeout = settings.prepare_timeout();
        let routes = Routes::build(
            settings,
            &self.health,
            &self.endpoints,
            &self.validators,
            self.contract.as_ref(),
            &self.authenticators,
        )?;
        for monitor in &self.monitors {
            tokio::time::timeout(prepare_timeout, monitor.check())
                .await
                .map_err(|_| ServerError::Dependency)??;
        }
        let outcome = self
            .runtime
            .apply(self.version, &selection, routes, budget)
            .await?;
        self.drain_timeout = drain_timeout;
        if outcome.published {
            self.gate.publish_limits()?;
        }
        if let Some(error) = outcome.cleanup_error {
            use ferrum_error::FerrumError;
            ferrum_observability::event("reload.cleanup_pending", Some(error.metadata().code()));
        }
        Ok(outcome.published)
    }

    pub(crate) async fn shutdown(&mut self) -> Result<(), ServerError> {
        self.health.write().map_err(|_| ServerError::State)?.drain();
        self.runtime.shutdown().await?;
        self.health.write().map_err(|_| ServerError::State)?.stop();
        Ok(())
    }
}
