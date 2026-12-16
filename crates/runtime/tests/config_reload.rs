//! 以同步設定來源和非同步服務同時驗證整體切換、讀取隔離與拒絕行為。
#![forbid(unsafe_code)]

use std::convert::Infallible;
use std::error::Error;
use std::num::NonZeroU64;
use std::time::Duration;

use ferrum_config::{Loader, Settings, Source};
use ferrum_kernel::{ModuleDescriptor, ModuleId, Version};
use ferrum_runtime::{
    Budget, Lifecycle, Outcome, Preparation, Registry, Runtime, RuntimeError, Selection,
};

struct Driver;

impl Lifecycle for Driver {
    type Instance = ();
    type Error = Infallible;

    async fn prepare(&self, _: &ModuleId, _: Preparation<'_, ()>) -> Result<(), Self::Error> {
        Ok(())
    }

    async fn stop(&self, _: &ModuleId, _: &mut ()) -> Result<(), Self::Error> {
        Ok(())
    }
}

fn budget(settings: &Settings) -> Result<Budget, RuntimeError> {
    Budget::new(settings.prepare_timeout(), settings.drain_timeout(), 8)
}

async fn update(
    rt: &mut Runtime<Driver, Settings>,
    revision: u64,
    raw: &str,
) -> Result<Outcome, Box<dyn Error>> {
    let settings = Loader::default().toml(Source::DefaultFile, raw)?.load()?;
    if let Ok(lease) = rt.reader().acquire()
        && !lease.data().changes(&settings).restart.is_empty()
    {
        return Err("此組合需要重啟".into());
    }
    let mut enabled = Selection::default();
    for id in settings.enabled() {
        enabled.enable(id.clone())?;
    }
    let rev = NonZeroU64::new(revision).ok_or("來源版本必須為正值")?;
    let limits = budget(&settings)?;
    Ok(rt.apply(rev, &enabled, settings, limits).await?)
}

#[tokio::test(start_paused = true)]
async fn a_rejected_candidate_never_exposes_a_partial_configuration() -> Result<(), Box<dyn Error>>
{
    let mut rt = Runtime::new(
        Registry::default(),
        Driver,
        budget(&Loader::default().load()?)?,
    );
    let first = update(&mut rt, 1, "").await?;
    for raw in [
        "runtime.prepare_timeout = '-1s'",
        "runtime.drain_timeout = '1s'\nhttp.port = 8080",
        "modules.not_compiled.enabled = true",
        "modules.a.enabled = true\nmodules.a.enabled = false",
    ] {
        assert!(update(&mut rt, 2, raw).await.is_err());
        let lease = rt.reader().acquire()?;
        assert_eq!(lease.generation(), first.generation);
        assert_eq!(lease.data().drain_timeout(), Duration::from_secs(10));
        assert!(lease.plan().order().is_empty());
    }
    rt.shutdown().await?;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_readers_never_mix_module_plan_and_settings() -> Result<(), Box<dyn Error>> {
    let mut registry = Registry::default();
    registry.register(ModuleDescriptor::new(
        "example".parse()?,
        "示範",
        Version::new(1, 0, 0),
        "示範啟停",
    )?)?;
    let mut rt = Runtime::new(registry, Driver, budget(&Loader::default().load()?)?);
    let _first = update(&mut rt, 1, "").await?;
    let reader = rt.reader();
    let observer = tokio::spawn(async move {
        for _ in 0..1000 {
            let lease = reader.acquire()?;
            assert!(lease.plan().order().iter().eq(lease.data().enabled()));
            tokio::task::yield_now().await;
        }
        Ok::<(), RuntimeError>(())
    });
    for n in 2..=50 {
        let input = if n % 2 == 0 {
            "modules.example.enabled = true"
        } else {
            ""
        };
        let outcome = update(&mut rt, n, input).await?;
        assert!(outcome.cleanup_error.is_none());
        assert_eq!(outcome.generation.get(), n);
    }
    observer.await??;
    rt.shutdown().await?;
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn module_custom_config_changes_trigger_rebuild_via_apply_with() -> Result<(), Box<dyn Error>>
{
    let mut registry = Registry::default();
    registry.register(ModuleDescriptor::new(
        "example".parse()?,
        "示範",
        Version::new(1, 0, 0),
        "自訂設定重載",
    )?)?;
    let mut rt = Runtime::new(registry, Driver, budget(&Loader::default().load()?)?);
    let first_cfg = Loader::default()
        .toml(
            Source::DefaultFile,
            "[modules.example]\nenabled = true\nprefix = 'A'",
        )?
        .load()?;
    let mut sel = Selection::default();
    for id in first_cfg.enabled() {
        sel.enable(id.clone())?;
    }
    let no_change = std::collections::BTreeSet::new();
    let b1 = budget(&first_cfg)?;
    let out1 = rt
        .apply_with(NonZeroU64::MIN, &sel, &no_change, b1, |_, _| {
            Ok(first_cfg.clone())
        })
        .await?;
    assert!(out1.published);
    let second_cfg = Loader::default()
        .toml(
            Source::DefaultFile,
            "[modules.example]\nenabled = true\nprefix = 'B'",
        )?
        .load()?;
    let changed = first_cfg.changes(&second_cfg).modules;
    assert_eq!(changed.len(), 1);
    let b2 = budget(&second_cfg)?;
    let out2 = rt
        .apply_with(
            NonZeroU64::new(2).ok_or("版本錯誤")?,
            &sel,
            &changed,
            b2,
            |_, _| Ok(second_cfg.clone()),
        )
        .await?;
    assert!(out2.published);
    assert_eq!(out2.affected, changed);
    rt.shutdown().await?;
    Ok(())
}
