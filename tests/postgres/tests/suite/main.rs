//! PostgreSQL 16 至 18 測試叢集，每個案例使用新建且不共用的資料庫。
#![forbid(unsafe_code)]

fn report(name: &str, mut values: Vec<std::time::Duration>) {
    let durations: Vec<_> = values.iter().map(std::time::Duration::as_nanos).collect();
    eprintln!("samples {name} ns={durations:?}");
    values.sort_unstable();
    let n = values.len();
    assert!(n >= 100);
    let percentile = |p: usize| {
        values
            .get((n * p).div_ceil(100) - 1)
            .expect("足夠樣本")
            .as_micros()
    };
    eprintln!(
        "{name} n={n} us p50={} p95={} p99={}",
        percentile(50),
        percentile(95),
        percentile(99)
    );
}

mod auth;
#[cfg(feature = "containers")]
mod container;
mod failures;
mod fixture;
mod meter;
mod migrations;
mod offline;
mod session_http;
mod transactions;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_18_contracts() -> Result {
    #[cfg(feature = "containers")]
    let resource = container::Resource::start().await?;
    #[cfg(feature = "containers")]
    let cluster = resource.cluster();
    #[cfg(not(feature = "containers"))]
    let cluster = fixture::Cluster::local()?;
    cluster.run("pool_reuse", transactions::pool_reuse).await?;
    cluster
        .run("destination", async |fixture| {
            session_http::address_contract(fixture, session_http::Suite::Main).await
        })
        .await?;
    cluster.run("session_http", session_http::contracts).await?;
    cluster.run("auth", auth::contracts).await?;
    cluster.run("upgrade", migrations::upgrade).await?;
    cluster.run("concurrent", migrations::concurrent).await?;
    cluster.run("history", migrations::history).await?;
    cluster.run("interrupted", migrations::interrupted).await?;
    cluster
        .run("non_transactional", migrations::non_transactional)
        .await?;
    cluster.run("rollback", transactions::rollback).await?;
    cluster.run("contention", transactions::contention).await?;
    cluster.run("capacity", transactions::capacity).await?;
    cluster.run("permissions", failures::permissions).await?;
    cluster.run("untrusted", failures::untrusted).await?;
    cluster.run("deadlock", failures::deadlock).await?;
    cluster
        .run("serialization", failures::serialization)
        .await?;
    cluster.run("commit", failures::commit).await?;
    cluster.run("schema", offline::validate).await?;
    #[cfg(feature = "containers")]
    resource.stop().await?;
    Ok(())
}

#[cfg(feature = "containers")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn postgres_16_and_17_auth_contracts() -> Result {
    for (image, version) in container::COMPATIBILITY {
        let resource = container::Resource::start_with(image, version).await?;
        let cluster = resource.cluster();
        let result = pool_and_auth(&cluster).await;
        resource.stop().await?;
        result?;
    }
    Ok(())
}

async fn pool_and_auth(cluster: &fixture::Cluster) -> Result {
    cluster.run("pool_reuse", transactions::pool_reuse).await?;
    cluster
        .run("destination", async |fixture| {
            session_http::address_contract(fixture, session_http::Suite::Compatibility).await
        })
        .await?;
    cluster.run("auth", auth::contracts).await
}

#[cfg(not(feature = "containers"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn isolated_pool_and_auth_contracts() -> Result {
    let mut cluster = fixture::Cluster::local()?;
    cluster.version = match std::env::var("FERRUM_TEST_COMPAT_VERSION") {
        Ok(v) if v == "160016" => 160016,
        Ok(v) if v == "170012" => 170012,
        Err(std::env::VarError::NotPresent) => 180007,
        _ => return Err("未支援的隔離相容性測試版本".into()),
    };
    pool_and_auth(&cluster).await
}
