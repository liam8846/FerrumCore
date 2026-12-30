//! 只由隔離測試入口執行的 Redis TLS、故障復原及 Release 量測。
#![forbid(unsafe_code)]

use ferrum_redis::{Quota, Redis, RedisError};
use std::io::{self, BufRead, Read, Write};
use std::net::Ipv4Addr;
use std::time::{Duration, Instant};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

fn end() -> Instant {
    Instant::now() + Duration::from_secs(2)
}

fn signal(action: &str) -> Result {
    writeln!(io::stdout().lock(), "{action}")?;
    io::stdout().flush()?;
    let mut line = String::new();
    io::stdin().lock().take(8).read_line(&mut line)?;
    if line.trim() != "ok" {
        return Err("容器控制失敗".into());
    }
    Ok(())
}

fn main() -> Result {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let connection = runtime.block_on(Redis::connect(end()));
    let action = std::env::args().nth(1);
    if action.as_deref() == Some("reject") {
        assert!(connection.is_err());
        return Ok(());
    }
    let client = connection?;
    if let Some(action) = action {
        return match action.as_str() {
            "joint-capacity" => runtime.block_on(joint_capacity(&client)),
            "unknown" => unknown(&runtime, client),
            "fence" => fence(&runtime, client),
            "take" | "deny" | "unready" => runtime.block_on(verify(&client, &action)),
            _ => Err("未定義的演練".into()),
        };
    }
    runtime.block_on(measure(&client))?;
    let samples = runtime.block_on(quotas(&client))?;
    signal("full")?;
    expiration(&runtime, samples)?;
    signal("pause")?;
    runtime.block_on(outage(&client))?;
    signal("resume")?;
    runtime.block_on(recover(&client))?;
    writeln!(
        io::stdout().lock(),
        "PASS TLS ACL recovery connections={} failures={}",
        client.connections(),
        client.failures()
    )?;
    Ok(())
}

async fn verify(client: &Redis, action: &str) -> Result {
    if action == "unready" {
        assert!(client.check_quota(Quota::Login, end()).await.is_err());
    } else {
        let ip = Ipv4Addr::new(192, 0, 2, 88);
        let result = client.admit(Quota::Login, ip.into(), end()).await;
        if action == "take" {
            assert!(result?);
            client.check_quota(Quota::Login, end()).await?;
        } else {
            assert!(result.is_err());
        }
    }
    client.close(end()).await?;
    Ok(())
}

fn fence(runtime: &tokio::runtime::Runtime, client: Redis) -> Result {
    let peer = runtime.block_on(Redis::connect(end()))?;
    let clients = [
        (client, Ipv4Addr::new(192, 0, 2, 101)),
        (peer, Ipv4Addr::new(192, 0, 2, 102)),
    ];
    for (client, ip) in &clients {
        assert!(runtime.block_on(client.admit(Quota::Login, (*ip).into(), end()))?);
        assert_eq!(client.stats().counts(), (1, 0));
    }
    signal("active")?;
    for (client, ip) in clients {
        let result = runtime.block_on(client.admit(Quota::Login, ip.into(), end()));
        assert_eq!(result, Err(RedisError::Unknown));
        assert_eq!(client.stats().counts(), (1, 1));
        runtime.block_on(client.close(end()))?;
    }
    signal("fenced")
}

fn unknown(runtime: &tokio::runtime::Runtime, client: Redis) -> Result {
    let stats = client.stats();
    let first = Ipv4Addr::new(192, 0, 2, 89);
    signal("suppress")?;
    let lost = runtime.block_on(client.admit(Quota::Login, first.into(), end()));
    assert_eq!(lost, Err(RedisError::Unknown));
    assert_eq!(
        runtime.block_on(client.probe(end())),
        Err(RedisError::Unavailable)
    );
    assert_eq!(stats.counts(), (1, 1));
    signal("verify")?;
    runtime.block_on(reconnect(&client))?;
    signal("suppress")?;
    runtime.block_on(cancel_after_debit(&client))?;
    assert_eq!(
        runtime.block_on(client.probe(end())),
        Err(RedisError::Unavailable)
    );
    assert_eq!(stats.counts(), (2, 2));
    signal("verify")?;
    runtime.block_on(reconnect(&client))?;
    runtime.block_on(client.close(end()))?;
    drop(client);
    assert_eq!(stats.counts(), (3, 2));
    signal("retired")
}

async fn cancel_after_debit(client: &Redis) -> Result {
    let second = Ipv4Addr::new(192, 0, 2, 90);
    let mut jobs = tokio::task::JoinSet::new();
    jobs.spawn_blocking(|| signal("cancel").is_ok());
    let confirmed = tokio::select! {
        biased;
        _ = client.admit(Quota::Login, second.into(), end()) => false,
        result = tokio::time::timeout_at(end().into(), jobs.join_next()) => matches!(result, Ok(Some(Ok(true)))),
    };
    assert!(confirmed);
    Ok(())
}

async fn measure(client: &Redis) -> Result {
    assert!(client.probe(Instant::now()).await.is_err());
    let mut times = Vec::with_capacity(1000);
    for _ in 0..1000 {
        let start = Instant::now();
        client.probe(end()).await?;
        times.push(start.elapsed().as_micros());
    }
    times.sort_unstable();
    let rank = |p: usize| times.get(p * 10 - 1).copied().ok_or("缺少樣本");
    writeln!(
        io::stdout().lock(),
        "PING n=1000 us p50={} p95={} p99={}",
        rank(50)?,
        rank(95)?,
        rank(99)?
    )?;
    assert_eq!(client.connections(), 1);
    Ok(())
}

struct Samples {
    peer: Redis,
    fill: Instant,
    times: Vec<u128>,
    elapsed: Duration,
}

async fn exhaust(client: &Redis, quota: Quota, ip: Ipv4Addr, until: Instant) -> Result {
    for _ in 0..64 {
        if !client.admit(quota, ip.into(), until).await? {
            return Ok(());
        }
    }
    Err("既有來源未進入超額狀態".into())
}

async fn joint_capacity(client: &Redis) -> Result {
    let peer = Redis::connect(end()).await?;
    let until = Instant::now() + Duration::from_secs(60);
    for index in 0..16384u32 {
        let ip = Ipv4Addr::from(index);
        let (source, login) = tokio::try_join!(
            client.admit(Quota::Source, ip.into(), until),
            peer.admit(Quota::Login, ip.to_ipv6_mapped().into(), until),
        )?;
        assert!(source && login);
    }
    let victim = Ipv4Addr::UNSPECIFIED;
    exhaust(&peer, Quota::Login, victim, until).await?;
    for host in 1..=16 {
        let newcomer = Ipv4Addr::new(127, 0, 0, host);
        assert_eq!(
            peer.admit(Quota::Login, newcomer.into(), until).await,
            Err(RedisError::Capacity)
        );
    }
    assert!(!peer.admit(Quota::Login, victim.into(), until).await?);
    for (driver, quota) in [(client, Quota::Login), (&peer, Quota::Source)] {
        assert_eq!(
            driver.admit(quota, Ipv4Addr::LOCALHOST.into(), until).await,
            Err(RedisError::Capacity)
        );
        assert_eq!(
            driver.check_quota(quota, until).await,
            Err(RedisError::Capacity)
        );
        assert_eq!(driver.connections(), 1);
        assert_eq!(driver.failures(), 0);
        driver.close(until).await?;
    }
    Ok(())
}

async fn quotas(client: &Redis) -> Result<Samples> {
    let peer = Redis::connect(end()).await?;
    for quota in [Quota::Login, Quota::Source] {
        peer.check_quota(quota, end()).await?;
    }
    let ip = Ipv4Addr::LOCALHOST;
    let start = Instant::now();
    for _ in 0..2 {
        assert!(client.admit(Quota::Login, ip.into(), end()).await?);
        assert!(
            peer.admit(Quota::Login, ip.to_ipv6_mapped().into(), end())
                .await?
        );
    }
    let (a, b) = tokio::join!(
        client.admit(Quota::Login, ip.into(), end()),
        peer.admit(Quota::Login, ip.into(), end())
    );
    assert_ne!(a?, b?);
    assert!(start.elapsed() < Duration::from_secs(1));
    let deadline = end();
    while !peer.admit(Quota::Login, ip.into(), deadline).await? {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(start.elapsed() >= Duration::from_millis(999));
    let mut times = Vec::with_capacity(16384);
    let fill = Instant::now();
    for index in 0..16384u32 {
        let request = Instant::now();
        assert!(
            client
                .admit(Quota::Source, Ipv4Addr::from(index).into(), end())
                .await?
        );
        times.push(request.elapsed().as_micros());
    }
    let elapsed = fill.elapsed();
    let source = Quota::Source;
    assert_eq!(
        peer.admit(source, ip.into(), end()).await,
        Err(RedisError::Capacity)
    );
    Ok(Samples {
        peer,
        fill,
        times,
        elapsed,
    })
}

fn expiration(runtime: &tokio::runtime::Runtime, samples: Samples) -> Result {
    let Samples {
        peer,
        fill,
        mut times,
        elapsed,
    } = samples;
    let ip = Ipv4Addr::LOCALHOST;
    let source = Quota::Source;
    let limit = fill + Duration::from_secs(70);
    loop {
        match runtime.block_on(peer.admit(source, ip.into(), limit)) {
            Ok(true) => break,
            Err(RedisError::Capacity) => (),
            Err(RedisError::CountMismatch) => {
                assert!(fill.elapsed() >= Duration::from_millis(59999));
                signal("uneven")?;
                runtime.block_on(reconnect(&peer))?;
            }
            Err(error) => return Err(error.into()),
            Ok(false) => return Err("新來源發生超額".into()),
        }
        if Instant::now() >= limit {
            return Err("欄位未回收".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let first = fill.elapsed();
    assert!(first >= Duration::from_millis(59999) && Instant::now() < limit);
    signal("reclaimed")?;
    assert!(runtime.block_on(peer.admit(source, ip.into(), end()))?);
    runtime.block_on(peer.close(end()))?;
    times.sort_unstable();
    let rank = |p: usize| {
        times
            .get((16384 * p).div_ceil(100) - 1)
            .ok_or("缺少配額樣本")
    };
    writeln!(
        io::stdout().lock(),
        "QUOTA replicas=2 login=5 ttl_ms={} n=16384 us p50={} p95={} p99={} elapsed_us={} errors=0 rps={:.2}",
        first.as_millis(),
        rank(50)?,
        rank(95)?,
        rank(99)?,
        elapsed.as_micros(),
        16384.0 / elapsed.as_secs_f64()
    )?;
    Ok(())
}

async fn outage(client: &Redis) -> Result {
    let start = Instant::now();
    let result = client
        .admit(
            Quota::Login,
            Ipv4Addr::LOCALHOST.into(),
            start + Duration::from_millis(100),
        )
        .await;
    assert_eq!(result, Err(RedisError::Unknown));
    assert!(start.elapsed() < Duration::from_millis(500));
    assert_eq!(client.probe(end()).await, Err(RedisError::Unavailable));
    assert_eq!(client.connections(), 1);
    Ok(())
}

async fn reconnect(client: &Redis) -> Result {
    let deadline = end();
    while client.probe(deadline).await.is_err() {
        if Instant::now() >= deadline {
            return Err("Redis 復原逾時".into());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(())
}

async fn recover(client: &Redis) -> Result {
    reconnect(client).await?;
    let deadline = end();
    assert_eq!(client.connections(), 2);
    assert_eq!(client.failures(), 1);
    client.close(deadline).await?;
    assert!(client.probe(end()).await.is_err());
    Ok(())
}
