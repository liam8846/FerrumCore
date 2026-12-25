use super::super::report;
use super::{Duration, HTTPS, Result, Server, fs, metric, sleep};
use std::time::Instant;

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
    let original = fs::read_to_string(&path)?;
    let modified = original.replace("[http]", "[http]\nper_ip_rate_per_sec=12\nper_ip_burst=24");
    assert!(modified != original);
    let login = server.sign_in().await?;
    let cookie = login.credential()?;
    let mut applied = publications(server)?;
    for phase in ["before", "during", "after"] {
        let sources = metric(
            &server.statistics().await?,
            "ferrum_http_rate_limit_sources",
        )?;
        assert!(sources >= target);
        let mut values = Vec::with_capacity(200);
        for batch in 0..4 {
            wait_publication(server, applied).await?;
            let requests = sample(server, cookie, batch, &mut values);
            if phase == "during" {
                let start = Instant::now();
                fs::write(&path, if batch % 2 == 0 { &modified } else { &original })?;
                applied += 1;
                let publication = async {
                    wait_publication(server, applied).await?;
                    Ok::<_, Box<dyn std::error::Error>>(start.elapsed())
                };
                let (elapsed, ()) = tokio::try_join!(publication, requests)?;
                eprintln!(
                    "publication target={target} batch={batch} us={}",
                    elapsed.as_micros()
                );
            } else {
                requests.await?;
            }
        }
        wait_publication(server, applied).await?;
        report(
            &format!("reload.{phase} target={target} sources={sources}"),
            values,
        );
    }
    server.session("logout", cookie).await?.cleared();
    Ok(())
}

async fn sample(server: &Server, cookie: &str, batch: usize, values: &mut Vec<Duration>) -> Result {
    for index in batch * 50..(batch + 1) * 50 {
        let headers = format!("{HTTPS}X-Forwarded-For: 198.18.0.{index}\r\n");
        let start = Instant::now();
        let response = server.request("me", cookie, &headers, "").await?;
        values.push(start.elapsed());
        response.expect_status(200);
        sleep(Duration::from_millis(12)).await;
    }
    Ok(())
}

fn publications(server: &Server) -> Result<usize> {
    let events = fs::read_to_string(&server.log)?;
    assert!(!events.contains("reload.rejected"));
    Ok(events.matches("reload.applied").count())
}

async fn wait_publication(server: &Server, expected: usize) -> Result {
    super::timeout(Duration::from_secs(5), async {
        while publications(server)? < expected {
            sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(publications(server)?, expected);
        Ok::<_, Box<dyn std::error::Error>>(())
    })
    .await?
}
