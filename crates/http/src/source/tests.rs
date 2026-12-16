use super::*;
use crate::fixtures;

#[tokio::test]
async fn file_monitor_publishes_new_routes_and_retires_them() -> Result<(), ServerError> {
    let mut input = input();
    let folder = input.file.clone();
    tokio::fs::create_dir(&folder).await?;
    input.file = folder.join("default.toml");
    let input = Arc::new(input);
    let initial = "version=1\n";
    tokio::fs::write(&input.file, initial).await?;
    let mut service = Service::start(fixtures::application(), input.read().await?).await?;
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
    tokio::fs::remove_file(&input.file).await?;
    tokio::fs::remove_dir(folder).await?;
    service.shutdown().await?;
    result
}

fn input() -> Input {
    Input {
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
async fn unstable_inputs_and_large_documents_never_become_valid_settings() {
    let input = input();
    assert!(input.read().await.is_err());
    assert!(read_document(&std::env::temp_dir()).await.is_err());
    tokio::fs::write(&input.file, vec![b' '; 65537])
        .await
        .expect("寫入檔案");
    assert!(input.read().await.is_err());
    tokio::fs::write(&input.file, "version=1")
        .await
        .expect("寫入版本");
    let settings = input.stable().await.expect("兩次內容一致");
    assert_eq!(settings.port().get(), 1234);
    tokio::fs::remove_file(&input.file)
        .await
        .expect("清除測試檔");
}
