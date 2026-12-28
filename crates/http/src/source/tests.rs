use super::*;
use crate::fixtures;

#[tokio::test]
async fn file_monitor_publishes_new_routes_and_retires_them() -> Result<(), ServerError> {
    let (input, folder) = isolated_input().await?;
    let input = Arc::new(input);
    let initial = "version=1\n";
    tokio::fs::write(&input.file, initial).await?;
    let mut service =
        Service::start(fixtures::application(), input.read(deadline()).await?).await?;
    let gate = Arc::clone(&service.gate);
    let exercise = async {
        for (text, expected) in [
            (format!("{initial}{}", fixtures::ENABLED), 200),
            (initial.to_owned(), 404),
        ] {
            tokio::fs::write(&input.file, text).await?;
            let observe = async {
                loop {
                    let request = fixtures::post(r#"{"value":1}"#);
                    if gate
                        .respond(request, fixtures::ids(), fixtures::local())
                        .await
                        .status()
                        == expected
                    {
                        break;
                    }
                    sleep(Duration::from_millis(50)).await;
                }
            };
            timeout(Duration::from_secs(7), observe)
                .await
                .map_err(|_| ServerError::Unstable)?;
        }
        Ok::<_, ServerError>(())
    };
    let result = tokio::select! {
        result=monitor(&mut service,Arc::clone(&input))=>result.and(Err(ServerError::State)),
        result=exercise=>result,
    };
    input.jobs.drain(deadline().into_std()).await?;
    tokio::fs::remove_file(&input.file).await?;
    tokio::fs::remove_dir(folder).await?;
    service.shutdown().await?;
    result
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(5)
}

async fn isolated_input() -> Result<(Input, PathBuf), ServerError> {
    let mut input = input();
    let folder = input.file.clone();
    tokio::fs::create_dir(&folder).await?;
    input.file = folder.join("default.toml");
    Ok((input, folder))
}

fn input() -> Input {
    Input {
        jobs: ferrum_runtime::Blocking::new(4).expect("檔案工作上限"),
        file: std::env::temp_dir().join(format!(
            "ferrum-read-{}-{}.toml",
            std::process::id(),
            ferrum_observability::Identifiers::issue()
                .expect("識別碼")
                .request_id()
        )),
        environment: vec![("FERRUM__HTTP__PORT".into(), "3131".into())],
        port: Some(1234),
    }
}

#[test]
fn explicit_version_is_mandatory_and_cli_overrides_the_environment() {
    let input = input();
    assert!(matches!(input.parse(""), Err(ServerError::Unstable)));
    assert!(input.parse("version=2").is_err());
    let settings = input
        .parse("version=1\n[http]\nport=8080")
        .expect("明確版本");
    assert_eq!(settings.port().get(), 1234);
    assert_eq!(settings.origin("http.port"), Some(&Source::CommandLine));
}

#[tokio::test]
async fn atomic_replacement_between_reads_rejects_the_pair_until_stable() -> Result<(), ServerError>
{
    let (input, folder) = isolated_input().await?;
    let staged = input.file.with_extension("pending");
    let old = "version=1\n[http]\nper_ip_rate_per_sec=12\n";
    let new = "version=1\n[http]\nper_ip_rate_per_sec=14\n";
    tokio::fs::write(&input.file, old).await?;
    let first = input.read_document(deadline()).await?;
    assert_eq!(input.parse(&first)?.per_ip_rate_per_sec(), 12);
    tokio::fs::write(&staged, new).await?;
    tokio::fs::rename(&staged, &input.file).await?;
    let changed = input.confirm_document(&first, deadline()).await;
    let stable = input.stable(deadline()).await?;
    tokio::fs::remove_file(&input.file).await?;
    tokio::fs::remove_dir(folder).await?;
    assert!(matches!(changed, Err(ServerError::Unstable)));
    assert_eq!(stable.per_ip_rate_per_sec(), 14);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn rejected_pair_keeps_routes_and_debt_until_one_stable_swap() -> Result<(), ServerError> {
    let (input, folder) = isolated_input().await?;
    let staged = input.file.with_extension("pending");
    let old = format!(
        "version=1\n[http]\nper_ip_rate_per_sec=1\nper_ip_burst=1\n{}",
        fixtures::ENABLED
    );
    let new = old.replace("per_ip_burst=1", "per_ip_burst=2");
    tokio::fs::write(&input.file, old).await?;
    let mut service =
        Service::start(fixtures::application(), input.read(deadline()).await?).await?;
    let gate = Arc::clone(&service.gate);
    let request = |ip| gate.respond(fixtures::post(r#"{"value":1}"#), fixtures::ids(), ip);
    let first = input.read_document(deadline()).await?;
    tokio::fs::write(&staged, new).await?;
    tokio::fs::rename(&staged, &input.file).await?;
    assert_eq!(request(fixtures::local()).await.status(), 200);
    let attempt = async {
        let settings = input.confirm_document(&first, deadline()).await?;
        service.reload(settings).await
    }
    .await;
    assert!(matches!(attempt, Err(ServerError::Unstable)));
    assert_eq!(request(fixtures::local()).await.status(), 429);
    let peer = "192.0.2.1".parse().expect("隔離來源");
    assert_eq!(request(peer).await.status(), 200);
    assert_eq!(request(peer).await.status(), 429);
    assert!(service.reload(input.stable(deadline()).await?).await?);
    assert_eq!(request(fixtures::local()).await.status(), 429);
    assert!(!service.reload(input.stable(deadline()).await?).await?);
    let new_peer = "192.0.2.2".parse().expect("新來源");
    for status in [200, 200, 429] {
        assert_eq!(request(new_peer).await.status(), status);
    }
    tokio::fs::remove_file(&input.file).await?;
    tokio::fs::remove_dir(folder).await?;
    service.shutdown().await
}

#[tokio::test]
async fn unstable_inputs_and_large_documents_never_become_valid_settings() {
    let directory = Input {
        file: std::env::temp_dir(),
        ..input()
    };
    let input = input();
    assert!(input.read(deadline()).await.is_err());
    assert!(directory.read_document(deadline()).await.is_err());
    tokio::fs::write(&input.file, vec![b' '; 65537])
        .await
        .expect("寫入檔案");
    assert!(input.read(deadline()).await.is_err());
    tokio::fs::write(&input.file, "version=1")
        .await
        .expect("寫入版本");
    let settings = input.stable(deadline()).await.expect("兩次內容一致");
    assert_eq!(settings.port().get(), 1234);
    tokio::fs::remove_file(&input.file)
        .await
        .expect("清除測試檔");
}
