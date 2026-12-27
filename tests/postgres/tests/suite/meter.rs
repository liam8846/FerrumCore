use std::time::{Duration, Instant};

#[path = "../../../../apps/server/examples/measurement/resources.rs"]
mod resources;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

async fn snapshot(pid: u32) -> super::Result<resources::Usage> {
    let end = tokio::time::Instant::now() + Duration::from_secs(6);
    let mut jobs = tokio::task::JoinSet::new();
    jobs.spawn_blocking(move || resources::snapshot(pid));
    tokio::time::timeout_at(end, jobs.join_next())
        .await?
        .ok_or("未收到程序讀數")??
        .map_err(|_| "認證資源讀取失敗".into())
}

pub(super) struct Window {
    pid: u32,
    before: Option<resources::Usage>,
    started: Instant,
}

impl Window {
    pub(super) async fn start(pid: u32) -> super::Result<Self> {
        let before = if cfg!(debug_assertions) {
            None
        } else {
            Some(snapshot(pid).await?)
        };
        Ok(Self {
            pid,
            before,
            started: Instant::now(),
        })
    }

    pub(super) async fn finish(self, name: &str, n: usize) -> super::Result {
        let elapsed_ns = self.started.elapsed().as_nanos();
        if let Some(before) = self.before {
            let after = snapshot(self.pid).await?;
            let delta = resources::changes(before, after).map_err(|_| "資源讀數不連續")?;
            eprintln!("resources {name} n={n} elapsed_ns={elapsed_ns} {delta}");
        }
        Ok(())
    }
}
