use super::super::report;
use super::{Duration, HTTPS, Result, Server, metric, sleep};
use std::path::Path;
use tokio::fs;
use tokio::io::AsyncReadExt;
use tokio::time::{Instant, timeout_at};

const LIMIT: Duration = Duration::from_secs(5);

pub(super) async fn measure(server: &Server) -> Result {
    let mut start = 0;
    for target in [1024, 4096] {
        warm(server, start, target).await?;
        measure_load(server, target).await?;
        start = target;
    }
    Ok(())
}

async fn warm(server: &Server, start: u64, target: u64) -> Result {
    let mut interval = tokio::time::interval(Duration::from_millis(10));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    for index in start..target {
        interval.tick().await;
        let headers = format!(
            "{HTTPS}X-Forwarded-For: 198.18.{}.{}\r\n",
            index / 256,
            index % 256
        );
        server
            .request("me", "", &headers, "")
            .await?
            .expect_status(401);
    }
    Ok(())
}

async fn measure_load(server: &Server, target: u64) -> Result {
    let path = server.log.with_file_name("config").join("default.toml");
    let original = fs::read_to_string(&path).await?;
    let modified = original.replace("[http]", "[http]\nper_ip_rate_per_sec=12\nper_ip_burst=24");
    assert!(modified != original);
    let login = server.sign_in().await?;
    let cookie = login.credential()?;
    let mut events = Events::open(&server.log).await?;
    let mut expected = if target == 1024 { 0 } else { 4 };
    for phase in ["before", "during", "after"] {
        let sources = metric(
            &server.statistics().await?,
            "ferrum_http_rate_limit_sources",
        )?;
        assert!(sources >= target);
        let mut values = Vec::with_capacity(200);
        let window =
            crate::meter::Window::start(server.child.id().ok_or("測試程序未執行")?).await?;
        for batch in 0..4 {
            events.check(&path, expected).await?;
            let requests = sample(server, cookie, batch, &mut values);
            if phase == "during" {
                let next = if batch % 2 == 0 { &modified } else { &original };
                let end = Instant::now() + LIMIT;
                timeout_at(end, arm(&path)).await??;
                expected += 1;
                let publication = publish(&path, next, &mut events, expected, end);
                let (publication, requests) = tokio::join!(publication, requests);
                let elapsed = publication?;
                requests?;
                eprintln!(
                    "publication target={target} batch={batch} us={}",
                    elapsed.as_micros()
                );
            } else {
                requests.await?;
            }
        }
        events.check(&path, expected).await?;
        window
            .finish(&format!("reload.{target}.{phase}"), values.len())
            .await?;
        report(
            &format!("reload.{phase} target={target} sources={sources}"),
            values,
        );
    }
    server.session("logout", cookie).await?.cleared();
    assert!(fs::read_to_string(&path).await? == original);
    events.check(&path, expected).await?;
    Ok(())
}

async fn arm(path: &Path) -> Result {
    fs::File::create_new(path.with_extension("arm")).await?;
    while !fs::try_exists(path.with_extension("idle")).await? {
        sleep(Duration::from_millis(10)).await;
    }
    Ok(())
}

async fn publish(
    path: &Path,
    document: &str,
    events: &mut Events,
    expected: usize,
    end: Instant,
) -> Result<Duration> {
    let start = Instant::now();
    if start >= end {
        return Err("發布期限已過".into());
    }
    let mut jobs = tokio::task::JoinSet::new();
    let destination = path.to_owned();
    let text = document.to_owned();
    jobs.spawn_blocking(move || {
        replace(&destination, &text, end.into_std(), std::time::Instant::now)
    });
    confirm(&mut jobs, end).await?;
    timeout_at(end, async {
        while events.count().await? < expected {
            sleep(Duration::from_millis(20)).await;
        }
        events.check(path, expected).await?;
        let elapsed = start.elapsed();
        if Instant::now() >= end {
            return Err("發布確認超時".into());
        }
        Ok(elapsed)
    })
    .await
    .map_err(|_| "發布確認結果未明，禁止重播")?
}

async fn confirm(jobs: &mut tokio::task::JoinSet<std::io::Result<()>>, end: Instant) -> Result {
    match timeout_at(end, jobs.join_next()).await {
        Ok(Some(Ok(Ok(())))) if Instant::now() < end => Ok(()),
        Ok(Some(Ok(Err(error)))) => Err(error.into()),
        _ => Err("原子發布結果未明，禁止重播".into()),
    }
}

fn replace(
    path: &Path,
    text: &str,
    end: std::time::Instant,
    now: impl Fn() -> std::time::Instant,
) -> std::io::Result<()> {
    use std::{fs, io::Write};
    if now() >= end {
        return Err(std::io::Error::other("排隊已逾期"));
    }
    let staging = path.with_extension("pending");
    let mut file = fs::File::create_new(&staging)?;
    file.write_all(text.as_bytes())?;
    file.flush()?;
    file.sync_all()?;
    drop(file);
    if now() >= end {
        return Err(std::io::Error::other("發布前已逾期"));
    }
    fs::rename(staging, path)?;
    if now() >= end {
        return Err(std::io::Error::other("已替換但未交接，禁止重播"));
    }
    fs::remove_file(path.with_extension("idle"))
        .map_err(|_| std::io::Error::other("交接結果未明，禁止重播"))
}

#[test]
fn expiry_before_and_after_replace_never_releases_the_watcher() -> Result {
    use std::{cell::Cell, fs, time::Instant};
    let root = std::env::temp_dir().join(format!("ferrum-staged-{}", std::process::id()));
    fs::create_dir(&root)?;
    let path = root.join("default.toml");
    let idle = path.with_extension("idle");
    fs::write(&path, "old")?;
    fs::File::create_new(&idle)?;
    for expire in [2, 3] {
        let clock = Cell::new(0);
        let start = Instant::now();
        let end = start + LIMIT;
        let outcome = replace(&path, "new", end, || {
            clock.set(clock.get() + 1);
            if clock.get() >= expire { end } else { start }
        });
        assert!(outcome.is_err());
        assert!(idle.is_file());
        let expected = if expire == 2 { "old" } else { "new" };
        assert_eq!(fs::read_to_string(&path)?, expected);
        if expire == 2 {
            fs::remove_file(path.with_extension("pending"))?;
        }
    }
    fs::remove_file(idle)?;
    fs::remove_file(path)?;
    fs::remove_dir(root)?;
    Ok(())
}

#[tokio::test]
async fn timed_out_publisher_retains_the_worker_and_reports_an_unknown_outcome() -> Result {
    let (entered, started) = tokio::sync::oneshot::channel();
    let (release, hold) = std::sync::mpsc::sync_channel(1);
    let mut jobs = tokio::task::JoinSet::new();
    jobs.spawn_blocking(move || {
        entered.send(()).expect("通知開始");
        hold.recv_timeout(LIMIT).expect("解除工作");
        Ok(())
    });
    started.await?;
    let error = confirm(&mut jobs, Instant::now())
        .await
        .expect_err("不能接受過期結果");
    assert!(error.to_string().contains("未明"));
    assert_eq!(jobs.len(), 1);
    release.send(())?;
    jobs.join_next().await.expect("回收原工作")??;
    Ok(())
}

async fn sample(server: &Server, cookie: &str, batch: usize, values: &mut Vec<Duration>) -> Result {
    for index in batch * 50..(batch + 1) * 50 {
        values.push(sample_request(server, cookie, index).await?);
        sleep(Duration::from_millis(12)).await;
    }
    Ok(())
}

async fn sample_request(server: &Server, cookie: &str, index: usize) -> Result<Duration> {
    let headers = format!("{HTTPS}X-Forwarded-For: 198.18.0.{index}\r\n");
    let start = Instant::now();
    let response = server.request("me", cookie, &headers, "").await?;
    let elapsed = start.elapsed();
    response.expect_status(200);
    Ok(elapsed)
}

#[tokio::test]
async fn expired_publication_cannot_replace_or_release_the_source() -> Result {
    let root = std::env::temp_dir().join(format!("ferrum-expiry-{}", std::process::id()));
    fs::create_dir(&root).await?;
    let path = root.join("default.toml");
    let idle = path.with_extension("idle");
    fs::write(&path, "version=1").await?;
    fs::File::create_new(&idle).await?;
    let mut events = Events::open(&idle).await?;
    assert!(
        publish(&path, "version=1\n", &mut events, 1, Instant::now())
            .await
            .is_err()
    );
    drop(events);
    assert_eq!(fs::read_to_string(&path).await?, "version=1");
    assert!(!fs::try_exists(path.with_extension("pending")).await?);
    fs::remove_file(idle).await?;
    fs::remove_file(path).await?;
    fs::remove_dir(root).await?;
    Ok(())
}

struct Events {
    file: fs::File,
    pending: Vec<u8>,
    applied: usize,
}

impl Events {
    async fn open(path: &Path) -> Result<Self> {
        Ok(Self {
            file: fs::File::open(path).await?,
            pending: Vec::new(),
            applied: 0,
        })
    }

    async fn count(&mut self) -> Result<usize> {
        let mut buffer = [0; 8192];
        loop {
            let size = self.file.read(&mut buffer).await?;
            if size == 0 {
                return Ok(self.applied);
            }
            self.pending
                .extend_from_slice(buffer.get(..size).ok_or("日誌大小無效")?);
            while let Some(end) = self.pending.iter().position(|byte| *byte == b'\n') {
                let line = self.pending.drain(..=end).collect::<Vec<_>>();
                let line = std::str::from_utf8(&line)?;
                assert!(
                    !line.contains("reload.rejected"),
                    "重載遭拒，來源不穩定為 {}",
                    line.contains("server.unstable_source")
                );
                self.applied += line.matches("reload.applied").count();
            }
            if self.pending.len() > 65536 {
                return Err("事件超出上限".into());
            }
        }
    }

    async fn check(&mut self, path: &Path, expected: usize) -> Result {
        assert_eq!(self.count().await?, expected);
        let observed = path.with_extension("observed");
        if expected == 0 && !fs::try_exists(&observed).await? {
            return Ok(());
        }
        let mut records = String::new();
        fs::File::open(observed)
            .await?
            .take(257)
            .read_to_string(&mut records)
            .await?;
        let policies: String = (0..expected)
            .map(|i| format!("{} {}\n", i + 2, if i % 2 == 0 { "12 24" } else { "16 32" }))
            .collect();
        assert_eq!(records, policies);
        Ok(())
    }
}
