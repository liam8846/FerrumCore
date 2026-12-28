use std::{path::Path, process::Stdio, time::Duration};

use super::{
    Result,
    container::{COMPATIBILITY, Resource},
    fixture::Cluster,
};
use tokio::{process::Command, time::timeout};

pub(super) async fn exercise(release: bool) -> Result {
    if !release {
        for (image, version) in COMPATIBILITY {
            let resource = Resource::start_with(image, version).await?;
            let result = invoke(&resource.cluster(), false).await;
            resource.stop().await?;
            result?;
        }
    }
    let resource = Resource::start().await?;
    let result = invoke(&resource.cluster(), release).await;
    resource.stop().await?;
    result
}

async fn invoke(cluster: &Cluster, release: bool) -> Result {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()?;
    let mut child = Command::new("node")
        .current_dir(root)
        .arg(".github/scripts/postgres-linux.cjs")
        .arg(if release {
            "--client-auth"
        } else {
            "--client-contracts"
        })
        .env("DRILL_POSTGRES_ID", &cluster.container)
        .env("DRILL_DIRECTORY", &cluster.directory)
        .env("DRILL_VERSION", cluster.version.to_string())
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let status = timeout(Duration::from_secs(1800), child.wait()).await??;
    if !status.success() {
        return Err("隔離 Linux PostgreSQL 用戶端驗證失敗".into());
    }
    Ok(())
}
