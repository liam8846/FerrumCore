//! 本機限定的可重現 HTTP 量測。獨立程序、固定到達率，保留逐筆原始資料與每輪摘要。
#![forbid(unsafe_code)]

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;

mod echo;
#[path = "../../src/example.rs"]
mod example;
mod process;
mod resources;
mod service;
#[cfg(test)]
mod tests;
mod traffic;
mod wire;

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

const MODES: [&str; 4] = ["baseline", "minimal", "standard", "diagnostic"];
const REPETITIONS: usize = 2 * MODES.len();
const WINDOWS: usize = 30;

fn order(index: usize) -> [&'static str; 4] {
    let mut modes = MODES;
    modes.rotate_left(index % MODES.len());
    let [a, b, c, d] = modes;
    let mut sequence = [a, b, d, c];
    if index >= MODES.len() {
        sequence.reverse();
    }
    sequence
}

fn main() -> Result {
    if let Ok(mode) = std::env::var("FERRUM_MEASUREMENT_CHILD") {
        return service::start(&mode);
    }
    let soak = match std::env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [flag] if flag == "--soak" => true,
        [flag] if flag == "--pipeline" => return pipeline(),
        _ => return Err("只接受 --pipeline、--soak 或無參數".into()),
    };
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let base = Path::new("target/benchmarks");
    fs::create_dir_all(base)?;
    let kind = if soak { "soak" } else { "run" };
    let directory = base.join(format!("{kind}-{stamp}"));
    fs::create_dir(&directory)?;
    writeln!(
        io::stdout().lock(),
        "原始量測與摘要　{}",
        directory.display()
    )?;
    record_environment(&directory, soak)?;
    if soak {
        return endurance(&directory);
    }
    echo::compare(&directory)?;
    let mut failures = 0;
    for index in 0..REPETITIONS {
        let round = index + 1;
        for (position, mode) in order(index).into_iter().enumerate() {
            if let Err(error) = measure(&directory, mode, round, position + 1) {
                failures += 1;
                writeln!(io::stderr().lock(), "量測失敗 {mode} {round}　{error}")?;
                fs::write(
                    directory.join(format!("{mode}-{round}.failure")),
                    error.to_string(),
                )?;
            }
        }
    }
    if failures != 0 {
        return Err(format!("共有 {failures} 輪量測失敗").into());
    }
    Ok(())
}

fn pipeline() -> Result {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let path = Path::new("target/pipeline").join(format!("run-{stamp}"));
    fs::create_dir_all(&path)?;
    let server = process::Server::launch("standard", &path)?;
    drop(server.ready()?);
    let result = wire::Client::open(server.address())?.pipeline();
    let summary = server.finish(3)?;
    writeln!(io::stdout().lock(), "伺服器完成統計　{summary}")?;
    result?;
    Ok(())
}

fn endurance(directory: &Path) -> Result {
    let server = process::Server::launch("standard", directory)?;
    let mut probe = server.ready()?;
    for _ in 0..20 {
        probe.greet()?.expect_ok()?;
    }
    drop(probe);
    let start = Instant::now();
    for window in 1..=WINDOWS {
        let path = directory.join(format!("window-{window:02}"));
        fs::create_dir(&path)?;
        let before = resources::snapshot(server.id())?;
        let load = traffic::run(server.address())?;
        let after = resources::snapshot(server.id())?;
        let data = json!({"window":window,"load":load.report(&path)?,"resources":resources::changes(before,after)?});
        fs::write(path.join("summary.json"), serde_json::to_vec_pretty(&data)?)?;
        if !load.succeeded() {
            return Err("持續負載請求失敗".into());
        }
    }
    let burst = traffic::overload(&mut wire::Client::open(server.address())?)?;
    let telemetry = server.finish(traffic::COUNT * WINDOWS + traffic::BURST + 22)?;
    let data = json!({"seconds":start.elapsed().as_secs_f64(),"windows":WINDOWS,"burst":burst,"telemetry":telemetry});
    fs::write(
        directory.join("summary.json"),
        serde_json::to_vec_pretty(&data)?,
    )?;
    if burst == 0 || telemetry.get("dropped").and_then(serde_json::Value::as_u64) != Some(0) {
        return Err("未觀察到限流或記錄遺失".into());
    }
    Ok(())
}

fn measure(directory: &Path, mode: &str, round: usize, position: usize) -> Result {
    let path = directory.join(format!("{mode}-{round}"));
    fs::create_dir(&path)?;
    let start = Instant::now();
    let server = process::Server::launch(mode, &path)?;
    let mut probe = server.ready()?;
    let cold = start.elapsed();
    for _ in 0..20 {
        probe
            .greet()
            .map_err(|e| format!("暖機 {e}"))?
            .expect_ok()?;
    }
    drop(probe);
    let before = resources::snapshot(server.id())?;
    let traffic = traffic::run(server.address()).map_err(|e| format!("固定負載 {e}"))?;
    let after = resources::snapshot(server.id())?;
    let summary = traffic.report(&path)?;
    let burst = traffic::overload(&mut wire::Client::open(server.address())?)
        .map_err(|e| format!("超載 {e}"))?;
    let shutdown = Instant::now();
    let telemetry = server.finish(traffic::COUNT + traffic::BURST + 22)?;
    let drained = shutdown.elapsed();
    let data = json!({
        "mode":mode,"round":round,"position":position,"startup_us":cold.as_micros(),"drain_us":drained.as_micros(),
        "load":summary,"burst":burst,"telemetry":telemetry,
        "resources":resources::changes(before,after)?,
        "log_bytes":fs::metadata(path.join("events.jsonl"))?.len()
    });
    fs::write(path.join("summary.json"), serde_json::to_vec_pretty(&data)?)?;
    writeln!(io::stdout().lock(), "{data}")?;
    if !traffic.succeeded() || burst == 0 {
        return Err("未達基準測試行為條件".into());
    }
    Ok(())
}

fn record_environment(directory: &Path, soak: bool) -> Result {
    let host = resources::host()?;
    let metadata = json!({
        "format":2,
        "os":std::env::consts::OS,"arch":std::env::consts::ARCH,
        "cpu":host.get("cpu"),"memory_bytes":host.get("memory_bytes"),
        "cgroup_cpu":host.get("cgroup_cpu"),"cgroup_memory":host.get("cgroup_memory"),
        "binary":std::env::var("FERRUM_MEASUREMENT_BINARY")?,
        "build_overrides":std::env::var("FERRUM_MEASUREMENT_OVERRIDES")?,
        "parallelism":std::thread::available_parallelism()?.get(),
        "source":std::env::var("FERRUM_MEASUREMENT_SOURCE")?,
        "dirty":!output("git",&["status","--porcelain","--untracked-files=normal"])?.is_empty(),
        "cargo":output("cargo",&["--version"])?,
        "os_release":if cfg!(windows){output("cmd.exe",&["/d","/c","ver"])?}else{output("uname",&["-r"])?},
        "toolchain":output("rustc",&["-Vv"])?,
        "commit":output("git",&["rev-parse","HEAD"]).ok(),
        "staged_tree":std::env::var("FERRUM_BENCHMARK_TREE").ok(),
        "build_ms":std::env::var("FERRUM_MEASUREMENT_BUILD_MS").ok().and_then(|s|s.parse::<u64>().ok()),
        "profile":if cfg!(debug_assertions){"debug"}else{"release"},
        "executable_bytes":fs::metadata(std::env::current_exe()?)?.len(),
        "features":["example","metrics","openapi"],"db":false,
        "modes":if soak {vec!["standard"]}else{MODES.to_vec()},"rounds":if soak{1}else{REPETITIONS},
        "windows_per_process":if soak{WINDOWS}else{1},"warmup":20,"requests":traffic::COUNT,
        "workers":traffic::WORKERS,"requests_per_second":traffic::RATE,
        "burst_requests":traffic::BURST,"per_ip_rate_per_sec":process::SOURCE_RATE,
        "per_ip_burst":process::SOURCE_BURST,
        "endpoint":"POST /api/v1/greet","sample":"小明","percentile":"nearest-rank",
        "allocation_count":null,"thresholds_enforced":false
    });
    fs::write(
        directory.join("environment.json"),
        serde_json::to_vec_pretty(&metadata)?,
    )?;
    Ok(())
}

fn output(program: &str, arguments: &[&str]) -> Result<String> {
    let data = Command::new(program).args(arguments).output()?;
    if !data.status.success() {
        return Err("無法讀取量測環境".into());
    }
    Ok(String::from_utf8(data.stdout)?.trim().to_owned())
}
