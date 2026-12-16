//! 同一 PostgreSQL 18 測試叢集，每個案例使用新建且不共用的資料庫。
#![forbid(unsafe_code)]

#[cfg(feature = "containers")]
mod container;
mod failures;
mod fixture;
mod migrations;
mod offline;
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
