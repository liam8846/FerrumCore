use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ferrum_config::{Loader, Settings, Source};
use ferrum_error::error_code;
use notify::{EventKind, RecursiveMode, Watcher};
use secrecy::ExposeSecret;
use tokio::sync::mpsc;
use tokio::time::Instant;
use tokio::time::{sleep, timeout};

use crate::ServerError;
use crate::service::Service;

#[cfg(ferrum_reload_measurement)]
mod measurement;

#[cfg(test)]
mod tests;

pub(crate) struct Input {
    pub(crate) jobs: ferrum_runtime::Blocking,
    pub(crate) file: PathBuf,
    pub(crate) port: Option<u16>,
    pub(crate) environment: Vec<(String, String)>,
}

impl Input {
    pub(crate) fn local(port: Option<u16>) -> Result<Self, ServerError> {
        let mut environment = Vec::new();
        for (name, value) in std::env::vars_os() {
            let key = name.to_string_lossy();
            if key
                .get(..8)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("FERRUM__"))
            {
                if environment.len() >= 133 || key.len() > 160 || value.len() > 256 {
                    return Err(ServerError::Argument);
                }
                let value = value.into_string().map_err(|_| ServerError::Argument)?;
                environment.push((key.into_owned(), value));
            }
        }
        Ok(Self {
            jobs: ferrum_runtime::Blocking::new(4)?,
            file: PathBuf::from("config/default.toml"),
            environment,
            port,
        })
    }

    pub(crate) async fn read(&self, end: Instant) -> Result<Settings, ServerError> {
        let raw = self.read_document(end).await?;
        self.parse(&raw)
    }

    fn parse(&self, raw: &str) -> Result<Settings, ServerError> {
        let entries = self
            .environment
            .iter()
            .map(|(key, value)| (key.as_str(), value.as_str()));
        let mut loader = Loader::default()
            .toml(Source::DefaultFile, raw)?
            .environment("FERRUM", entries)?;
        if let Some(port) = self.port {
            loader = loader.port(port)?;
        }
        let settings = loader.load()?;
        if settings.origin("version") != Some(&Source::DefaultFile) {
            return Err(ServerError::Unstable);
        }
        Ok(settings)
    }

    async fn stable(&self, end: Instant) -> Result<Settings, ServerError> {
        let first = self.read_document(end).await?;
        self.confirm_document(&first, end).await
    }

    async fn confirm_document(&self, first: &str, end: Instant) -> Result<Settings, ServerError> {
        sleep(Duration::from_millis(100)).await;
        let second = self.read_document(end).await?;
        if first != second {
            return Err(ServerError::Unstable);
        }
        self.parse(&second)
    }

    async fn read_document(&self, end: Instant) -> Result<String, ServerError> {
        let path = self.file.clone();
        self.jobs
            .run(end.into_std(), move || read_document(&path, end.into_std()))
            .await?
    }
}

fn read_document(path: &Path, end: std::time::Instant) -> Result<String, ServerError> {
    let raw =
        ferrum_runtime::read_controlled(path, 65_536, end).map_err(|_| ServerError::Unstable)?;
    std::str::from_utf8(raw.expose_secret())
        .map(str::to_owned)
        .map_err(|_| ServerError::Unstable)
}

fn watch(file: PathBuf, notify: mpsc::Sender<()>) -> notify::Result<notify::RecommendedWatcher> {
    let name = file.file_name().map(|part| part.to_owned());
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        let relevant = match event {
            Ok(event) => {
                !matches!(event.kind, EventKind::Access(_))
                    && event
                        .paths
                        .iter()
                        .any(|path| path.file_name() == name.as_deref())
            }
            Err(_) => true,
        };
        if relevant {
            let _ = notify.try_send(());
        }
    })?;
    let parent = file
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    watcher.watch(parent, RecursiveMode::NonRecursive)?;
    Ok(watcher)
}

pub(crate) async fn monitor(service: &mut Service, input: Arc<Input>) -> Result<(), ServerError> {
    let (tx, mut notifications) = mpsc::channel(1);
    let path = input.file.clone();
    let end = Instant::now() + Duration::from_secs(5).min(service.prepare_timeout);
    let watcher = input
        .jobs
        .run(end.into_std(), move || watch(path, tx))
        .await?;
    if watcher.is_err() {
        ferrum_observability::event("reload.polling", Some(error_code!("config.watcher_failed")));
    }
    let mut failed = None;
    loop {
        #[cfg(ferrum_reload_measurement)]
        measurement::rendezvous(&input).await?;
        let interval = Duration::from_secs(2);
        if watcher.is_ok() && !notifications.is_closed() {
            let _ = timeout(interval, notifications.recv()).await;
        } else {
            sleep(interval).await;
        }
        let reload = async {
            let started = tokio::time::Instant::now();
            let limit = Duration::from_secs(5).min(service.prepare_timeout);
            let settings = tokio::time::timeout_at(started + limit, input.stable(started + limit))
                .await
                .map_err(|_| ServerError::Unstable)??;
            service.reload_from(settings, started).await
        };
        let result = reload.await;
        #[cfg(ferrum_reload_measurement)]
        measurement::record(&input, service, &result).await?;
        match result {
            Ok(changed) => {
                if changed {
                    ferrum_observability::event("reload.applied", None);
                }
                failed = None;
            }
            Err(error) if failed != Some(error.code()) => {
                failed = Some(error.code());
                ferrum_observability::event("reload.rejected", failed);
            }
            Err(_) => {}
        }
    }
}
