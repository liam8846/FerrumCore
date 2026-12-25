use super::super::report;
use super::{Duration, HTTPS, Result, Server, fs, metric, sleep};
use std::time::Instant;

pub(super) async fn measure(server: &Server) -> Result {
    let path = server.log.with_file_name("config").join("default.toml");
    let original = fs::read_to_string(&path)?;
    let modified = original.replace("[http]", "[http]\nper_ip_rate_per_sec=12\nper_ip_burst=24");
    for index in 0..1024 {
        let headers = format!(
            "{HTTPS}X-Forwarded-For: 198.18.{}.{}\r\n",
            index / 256,
            index % 256
        );
        server
            .request("me", "", &headers, "")
            .await?
            .expect_status(401);
        sleep(Duration::from_millis(10)).await;
    }
    let sources = metric(
        &server.statistics().await?,
        "ferrum_http_rate_limit_sources",
    )?;
    assert!(sources >= 1024);
    let login = server.sign_in().await?;
    let cookie = login.credential()?;
    let mut applied = publications(server)?;
    for phase in ["before", "during", "after"] {
        let mut values = Vec::new();
        for index in 0..200 {
            if phase == "during" && index % 50 == 0 {
                wait_publication(server, applied).await?;
                fs::write(
                    &path,
                    if index % 100 == 0 {
                        &modified
                    } else {
                        &original
                    },
                )?;
                applied += 1;
            }
            let headers = format!("{HTTPS}X-Forwarded-For: 198.18.0.{index}\r\n");
            let start = Instant::now();
            let response = server.request("me", cookie, &headers, "").await?;
            values.push(start.elapsed());
            response.expect_status(200);
            sleep(Duration::from_millis(12)).await;
        }
        wait_publication(server, applied).await?;
        report(&format!("reload.{phase} sources={sources}"), values);
    }
    server.session("logout", cookie).await?.cleared();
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
