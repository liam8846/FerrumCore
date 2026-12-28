//! 僅供隔離 PostgreSQL 端對端測試驗證提交結果未明的 HTTP 契約。
#![forbid(unsafe_code)]

use ferrum_db_postgres::{ConnectionSettings, Database, Isolation, Role};
use ferrum_error::error_code;
use ferrum_http::{
    ApiError, Application, Endpoint, Reply, RequestContext, ServerError, TestRequest, TestService,
};
use std::io::Write;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{Instant, timeout};

type Result<T = ()> = std::result::Result<T, Box<dyn std::error::Error>>;

const ROUTE: &str = "/api/v1/test/commit-unknown";
const SETTINGS: &str =
    "[runtime]\nrequest_timeout='150ms'\n[modules.example]\nenabled=true\n";

fn application(database: Arc<Database>) -> std::result::Result<Application, ServerError> {
    let endpoint = Endpoint::post(
        "example.commit_fixture",
        ROUTE,
        move |ctx: RequestContext, _: serde_json::Value| {
            let database = Arc::clone(&database);
            async move {
                let operation_id = ctx.request_id();
                database
                    .transaction(
                        Isolation::ReadCommitted,
                        ctx.lifetime().deadline(),
                        async move |connection| {
                            ferrum_db_postgres::sqlx::query(
                                "INSERT INTO ferrum_example.greetings (operation_id,message) VALUES ($1,$2)",
                            )
                            .bind(operation_id)
                            .bind("fixture")
                            .execute(connection)
                            .await?;
                            ctx.mark_mutation(error_code!("db.commit_unknown"));
                            Ok(())
                        },
                    )
                    .await
                    .map_err(|error| ApiError::from_error(&error))?;
                Ok(Reply::ok(true))
            }
        },
    )?
    .public();
    Application::default().register(ferrum_module_example::descriptor()?, [endpoint])
}

fn verify_response(response: &ferrum_http::TestResponse, elapsed: Duration) -> Result {
    if elapsed < Duration::from_millis(150) || elapsed >= Duration::from_secs(2) {
        return Err("提交結果未明回應未遵守請求期限".into());
    }
    if response.status() != 503 || response.header("retry-after").is_some() {
        return Err("提交結果未明回應的狀態或重試標頭錯誤".into());
    }
    if !response
        .header("content-type")
        .is_some_and(|value| value.starts_with("application/problem+json"))
    {
        return Err("提交結果未明回應不是 Problem JSON".into());
    }
    let problem = response.json_value()?;
    if problem.get("code").and_then(serde_json::Value::as_str) != Some("db.commit_unknown") {
        return Err("提交結果未明回應的錯誤碼不符契約".into());
    }
    Ok(())
}

async fn wait_for_release() -> Result {
    let input = tokio::task::spawn_blocking(|| {
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)
    });
    let bytes = timeout(Duration::from_secs(5), input).await???;
    if bytes == 0 {
        return Err("提交確認訊號提早關閉".into());
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result {
    let settings = ConnectionSettings::from_env(Role::Service).await?;
    let database = Arc::new(Database::connect(settings).await?);
    let service =
        TestService::start_from_toml(application(Arc::clone(&database))?, SETTINGS).await?;
    let request = TestRequest::post(ROUTE).json(&serde_json::json!({"message": "pending"}))?;
    let started = Instant::now();
    let response = service.send(request).await?;
    verify_response(&response, started.elapsed())?;
    println!("response");
    std::io::stdout().flush()?;
    wait_for_release().await?;
    service.shutdown().await?;
    database.close().await?;
    println!("done");
    Ok(())
}
