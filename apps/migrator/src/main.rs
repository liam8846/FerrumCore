//! 獨立 PostgreSQL 遷移計畫及執行入口。
#![forbid(unsafe_code)]

use std::io::{self, Write};
use std::process::ExitCode;

use ferrum_db_postgres::{ConnectionSettings, Database, PostgresError, Role};
use ferrum_error::{ErrorCode, FerrumError, error_code};
use ferrum_migration::Plan;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err((code, summary)) => {
            let _ = writeln!(io::stderr().lock(), "遷移工作未完成：{code}（{summary}）");
            ExitCode::FAILURE
        }
    }
}

fn failure(error: impl FerrumError) -> (ErrorCode, String) {
    (error.metadata().code(), error.to_string())
}

async fn run() -> Result<(), (ErrorCode, String)> {
    let mut args = std::env::args_os().skip(1);
    let operation = args.next();
    let command = operation.as_ref().and_then(|arg| arg.to_str());
    if args.next().is_some() || !matches!(command, Some("--plan" | "--check" | "--apply")) {
        return Err((
            error_code!("migrator.invalid_command"),
            "請指定 --plan、--check 或 --apply 其中一項參數".to_owned(),
        ));
    }
    let plan = Plan::merge([
        #[cfg(feature = "auth-storage")]
        ferrum_module_auth::migrations().map_err(failure)?,
        #[cfg(feature = "example")]
        ferrum_module_example::migrations().map_err(failure)?,
    ])
    .map_err(failure)?;
    if command == Some("--plan") {
        return describe(&plan).map_err(|_| {
            (
                error_code!("migrator.output_failed"),
                "輸出遷移計畫失敗".to_owned(),
            )
        });
    }
    let applied = execute(&plan, command == Some("--apply"))
        .await
        .map_err(failure)?;
    writeln!(io::stdout().lock(), "結構驗證通過　本次套用 {applied} 筆").map_err(|_| {
        (
            error_code!("migrator.output_failed"),
            "輸出驗證結果失敗".to_owned(),
        )
    })
}

async fn execute(plan: &Plan, apply: bool) -> Result<usize, PostgresError> {
    let settings = ConnectionSettings::from_env(Role::Migrator).await?;
    let db = Database::connect(settings).await?;
    let result = if apply { db.migrate(plan).await } else { Ok(0) };
    let checked = match result {
        Ok(count) => db.compatible(plan).await.map(|()| count),
        Err(error) => Err(error),
    };
    let closed = db.close().await;
    let count = checked?;
    closed?;
    Ok(count)
}

fn describe(plan: &Plan) -> io::Result<()> {
    let mut output = io::stdout().lock();
    for migration in plan.ordered() {
        let revision = migration.revision();
        write!(
            output,
            "{}@{} sha256=",
            revision.module(),
            revision.version()
        )?;
        for byte in migration.checksum() {
            write!(output, "{byte:02x}")?;
        }
        writeln!(output)?;
    }
    Ok(())
}
