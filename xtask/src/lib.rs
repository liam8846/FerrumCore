//! FerrumCore 本機與持續整合共用的工作區驗證工具。
#![forbid(unsafe_code)]

use std::env;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

mod architecture;
mod artifacts;
mod caddy;
mod dev_db;
mod graph;
mod quick;
mod release;
mod scaffold;
mod template;

#[cfg(test)]
mod tests;

type Step<'a> = (&'a str, &'a str);

const DOCTOR: &[Step] = &[
    ("rustc", "rustc --version --verbose"),
    ("cargo", "cargo --version"),
    ("rustfmt", "rustfmt --version"),
    ("clippy", "cargo clippy --version"),
];

const FEATURES: &[Step] = &[("dependency-graph", "dependency-graph")];
const EXHAUSTIVE: &[Step] = &[("facade-powerset", "facade-powerset")];
const CHECK: &[Step] = &[
    ("format", "cargo fmt --all -- --check"),
    (
        "source-rules",
        "cargo test --locked -p xtask --test standards",
    ),
    ("check", "cargo check --locked --workspace --all-targets"),
    ("core-dependencies", "core-dependencies"),
    ("dependency-graph", "dependency-graph"),
    (
        "features",
        "cargo hack check --locked --workspace --feature-powerset --depth 2 --all-targets",
    ),
    (
        "all-features",
        "cargo check --locked --workspace --all-targets --all-features",
    ),
];
const LINT: &[Step] = &[
    (
        "lint",
        "cargo clippy --locked --workspace --all-targets --all-features -- -D warnings",
    ),
    (
        "measurement-lint",
        "cargo clippy --locked --release -p ferrumcore-server --all-targets --no-default-features --features example,openapi,metrics -- -D warnings",
    ),
];
const TEST: &[Step] = &[
    ("test", "cargo test --locked --workspace --all-targets"),
    (
        "test-features",
        "cargo test --locked --workspace --all-targets --all-features",
    ),
    (
        "doctest",
        "cargo test --locked --workspace --doc --all-features",
    ),
];
const DOCS: &[Step] = &[(
    "docs",
    "cargo doc --locked --workspace --no-deps --all-features",
)];
const CONTRACTS: &[Step] = &[("openapi", "openapi")];
const BENCHMARK: &[Step] = &[("benchmark", "benchmark")];
const COVERAGE: &[Step] = &[(
    "coverage",
    "cargo llvm-cov --locked --workspace --all-targets --all-features --lcov --output-path target/coverage.lcov",
)];
const PIPELINE: &[Step] = &[("pipeline", "pipeline")];
const SOAK: &[Step] = &[("soak", "soak")];
const AUDIT: &[Step] = &[
    ("audit", "cargo deny --locked --all-features check"),
    (
        "postgres-audit",
        "cargo deny --locked --manifest-path tests/postgres/Cargo.toml --config tests/postgres/deny.toml --workspace --all-features check",
    ),
    ("secrets", "gitleaks dir --redact --no-banner ."),
];

const TEMPLATES: &[Step] = &[
    (
        "minimal-format",
        "cargo fmt --manifest-path templates/minimal/Cargo.toml --all -- --check",
    ),
    (
        "minimal-lint",
        "cargo clippy --locked --manifest-path templates/minimal/Cargo.toml --workspace --all-targets --all-features --target-dir target/templates/minimal -- -D warnings",
    ),
    (
        "minimal-default",
        "cargo test --locked --manifest-path templates/minimal/Cargo.toml --workspace --target-dir target/templates/minimal",
    ),
    (
        "minimal-features",
        "cargo test --locked --manifest-path templates/minimal/Cargo.toml --workspace --all-features --target-dir target/templates/minimal",
    ),
    (
        "minimal-audit",
        "cargo deny --manifest-path templates/minimal/Cargo.toml --workspace --all-features --locked check",
    ),
    (
        "standard-format",
        "cargo fmt --manifest-path templates/standard/Cargo.toml --all -- --check",
    ),
    (
        "standard-lint",
        "cargo clippy --locked --manifest-path templates/standard/Cargo.toml --workspace --all-targets --all-features --target-dir target/templates/standard -- -D warnings",
    ),
    (
        "standard-example-lint",
        "cargo clippy --locked --release --manifest-path templates/standard/Cargo.toml -p ferrumcore-standard --all-targets --no-default-features --features example,openapi,metrics --target-dir target/templates/standard -- -D warnings",
    ),
    (
        "standard-combinations",
        "cargo hack check --manifest-path templates/standard/Cargo.toml --locked --workspace --feature-powerset --all-targets --target-dir target/templates/standard",
    ),
    (
        "standard-default",
        "cargo test --locked --manifest-path templates/standard/Cargo.toml --workspace --target-dir target/templates/standard",
    ),
    (
        "standard-features",
        "cargo test --locked --manifest-path templates/standard/Cargo.toml --workspace --all-features --target-dir target/templates/standard",
    ),
    (
        "standard-audit",
        "cargo deny --manifest-path templates/standard/Cargo.toml --workspace --all-features --locked check",
    ),
];

const POSTGRES_BUILD: &[Step] = &[
    (
        "postgres-format",
        "cargo fmt --manifest-path tests/postgres/Cargo.toml -p ferrumcore-postgres-tests -- --check",
    ),
    (
        "postgres-lint",
        "cargo clippy --locked --manifest-path tests/postgres/Cargo.toml --all-targets --all-features --target-dir target/pg-suite -- -D warnings",
    ),
    (
        "postgres-local-lint",
        "cargo clippy --locked --manifest-path tests/postgres/Cargo.toml --all-targets --no-default-features --target-dir target/pg-suite -- -D warnings",
    ),
    (
        "postgres-build",
        "cargo test --locked --manifest-path tests/postgres/Cargo.toml --all-features --target-dir target/pg-suite --no-run",
    ),
];
const EXPORTS: &[Step] = &[("exports", "exports")];
const STACK: &[Step] = &[
    ("stack-fetch", "cargo fetch --locked"),
    (
        "stack-fixture",
        "cargo build --locked --manifest-path tests/postgres/Cargo.toml --target-dir target/pg-suite --example auth_e2e",
    ),
    (
        "stack-linux",
        "node .github/scripts/http2-linux.cjs --stack",
    ),
];
const HTTP2_LINUX: &[Step] = &[
    ("http2-linux-fetch", "cargo fetch --locked"),
    ("http2-linux", "node .github/scripts/http2-linux.cjs"),
];
const HTTP2: &[Step] = &[
    (
        "http2-tests",
        "cargo test --locked -p ferrumcore-http --features http2",
    ),
    (
        "http2-release",
        "cargo build --locked --release -p ferrumcore-server --features http2,example",
    ),
    ("http2-network", "node .github/scripts/http2-evidence.cjs"),
    ("http2-measure", "node .github/scripts/http2-measure.cjs"),
];
const JWT: &[Step] = &[
    (
        "jwt-tests",
        "cargo test --locked -p ferrumcore-jwt --all-features",
    ),
    (
        "jwt-release",
        "cargo build --release --locked -p ferrumcore-jwt --features verify --example jwt_check",
    ),
    ("jwt-verification", "node .github/scripts/jwt-evidence.cjs"),
    (
        "jwt-standalone",
        "cargo build --locked --release -p ferrumcore-server --features jwt",
    ),
    (
        "jwt-http",
        "node tests/postgres/examples/jwt_http.cjs --standalone",
    ),
    (
        "jwt-combined",
        "cargo build --locked --release -p ferrumcore-server --features jwt,auth,openapi",
    ),
    (
        "jwt-session",
        "cargo run --locked --manifest-path tests/postgres/Cargo.toml --target-dir target/pg-suite --example auth_e2e -- --jwt",
    ),
];
const REDIS: &[Step] = &[("redis", "node .github/scripts/redis-evidence.cjs")];
const CADDY: &[Step] = &[("caddy", "caddy")];
const AUTH_E2E: &[Step] = &[("auth-e2e", "auth-e2e")];
const AUTH_BENCHMARK: &[Step] = &[("auth-benchmark", "auth-benchmark")];
const AUTH_COMMANDS: &[&str] = &[
    "cargo fetch --locked",
    "cargo fetch --locked --manifest-path tests/postgres/Cargo.toml",
    "cargo test --frozen --release --manifest-path tests/postgres/Cargo.toml --target-dir target/pg-suite --test suite postgres_18_contracts -- --exact --nocapture",
];
const POSTGRES: &[Step] = &[
    ("postgres-fetch", "cargo fetch --locked"),
    (
        "postgres-containers",
        "cargo test --locked --manifest-path tests/postgres/Cargo.toml --all-features --target-dir target/pg-suite -- --nocapture",
    ),
];
const POSTGRES_LINUX: &[Step] = &[(
    "postgres-linux",
    "node .github/scripts/postgres-linux.cjs --contracts",
)];
const AUTH_LINUX: &[Step] = &[(
    "auth-linux",
    "node .github/scripts/postgres-linux.cjs --auth",
)];
const POSTGRES_LOCAL: &[Step] = &[
    ("postgres-local-fetch", "cargo fetch --locked"),
    (
        "postgres-local",
        "cargo test --locked --manifest-path tests/postgres/Cargo.toml --no-default-features --target-dir target/pg-suite -- --nocapture",
    ),
];

fn plan(task: &str) -> Option<Vec<Step<'static>>> {
    match task {
        "doctor" => Some(DOCTOR.to_vec()),
        "check" => Some(CHECK.to_vec()),
        "features" => Some(FEATURES.to_vec()),
        "facade-powerset" => Some(EXHAUSTIVE.to_vec()),
        "lint" => Some(LINT.to_vec()),
        "test" => Some(TEST.to_vec()),
        "docs" => Some(DOCS.to_vec()),
        "contracts" => Some(CONTRACTS.to_vec()),
        "benchmark" => Some(BENCHMARK.to_vec()),
        "soak" => Some(SOAK.to_vec()),
        "pipeline" => Some(PIPELINE.to_vec()),
        "coverage" => Some(COVERAGE.to_vec()),
        "audit" => Some(AUDIT.to_vec()),
        "templates" => Some(TEMPLATES.to_vec()),
        "exports" => Some(EXPORTS.to_vec()),
        "stack" => Some(STACK.to_vec()),
        "http2-linux" => Some(HTTP2_LINUX.to_vec()),
        "http2" => Some(HTTP2.to_vec()),
        "jwt" => Some(JWT.to_vec()),
        "redis" => Some(REDIS.to_vec()),
        "caddy" => Some(CADDY.to_vec()),
        "auth-benchmark" => Some(AUTH_BENCHMARK.to_vec()),
        "auth-e2e" => Some(AUTH_E2E.to_vec()),
        "postgres" => Some(POSTGRES.to_vec()),
        "postgres-local" => Some(POSTGRES_LOCAL.to_vec()),
        "postgres-linux" => Some(POSTGRES_LINUX.to_vec()),
        "auth-linux" => Some(AUTH_LINUX.to_vec()),
        "postgres-build" => Some(POSTGRES_BUILD.to_vec()),
        "fmt" => Some(vec![("format-write", "cargo fmt --all")]),
        "ci-quality" => Some([DOCTOR, CHECK, LINT, AUDIT].concat()),
        "ci-tests" => Some([TEST, DOCS, CONTRACTS].concat()),
        "ci-templates" => Some([TEMPLATES, POSTGRES_BUILD].concat()),
        "verify" => Some(
            [
                DOCTOR,
                CHECK,
                LINT,
                TEST,
                DOCS,
                CONTRACTS,
                TEMPLATES,
                POSTGRES_BUILD,
                AUDIT,
            ]
            .concat(),
        ),
        _ => None,
    }
}

fn workspace_root(start: &Path) -> io::Result<PathBuf> {
    start
        .ancestors()
        .find(|dir| dir.join("xtask/Cargo.toml").is_file() && dir.join("Cargo.toml").is_file())
        .map(Path::to_path_buf)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "目前路徑不在 FerrumCore 工作區"))
}

fn execute(command: &str) -> io::Result<bool> {
    let root = workspace_root(&env::current_dir()?)?;
    if command == "exports" {
        return forward(
            Command::new("node")
                .arg(".github/scripts/exports.cjs")
                .arg(env::current_exe()?)
                .current_dir(&root),
        );
    }
    if command == "auth-benchmark" {
        return run_auth_commands(|command| external(command, &root));
    }
    if matches!(command, "caddy" | "auth-e2e") {
        return caddy::verify(&root, command == "auth-e2e");
    }
    if command == "core-dependencies" {
        return architecture::check(&root);
    }
    if command == "facade-powerset" {
        return graph::exhaustive(&root);
    }
    if command == "dependency-graph" {
        return graph::check(&root);
    }
    if command == "openapi" {
        return artifacts::contracts(&root);
    }
    if matches!(command, "benchmark" | "soak" | "pipeline") {
        return artifacts::benchmark(&root, command);
    }
    external(command, &root)
}

fn run_auth_commands(mut run: impl FnMut(&str) -> io::Result<bool>) -> io::Result<bool> {
    for command in AUTH_COMMANDS {
        if !run(command)? {
            return Ok(false);
        }
    }
    Ok(true)
}

fn external(command: &str, root: &Path) -> io::Result<bool> {
    let mut words = command.split_ascii_whitespace();
    let program = words.next().ok_or(io::ErrorKind::InvalidInput)?;
    forward(Command::new(program).args(words).current_dir(root))
}

fn forward(command: &mut Command) -> io::Result<bool> {
    let mut child = command.stdout(Stdio::piped()).spawn()?;
    let forwarded = child
        .stdout
        .take()
        .ok_or(io::ErrorKind::BrokenPipe)
        .map_err(io::Error::from)
        .and_then(|mut pipe| io::copy(&mut pipe, &mut io::stderr()));
    let status = child.wait()?;
    forwarded?;
    Ok(status.success())
}

fn verify(
    steps: &[Step],
    mut run: impl FnMut(&str) -> io::Result<bool>,
    mut report: impl Write,
) -> io::Result<bool> {
    let mut passed = true;
    for (name, command) in steps {
        let started = std::time::Instant::now();
        let status = match run(command) {
            Ok(true) => "PASS",
            Ok(false) => "FAIL",
            Err(error) => {
                writeln!(io::stderr(), "{name} 無法執行，{error}")?;
                "ERROR"
            }
        };
        passed &= status == "PASS";
        writeln!(
            io::stderr(),
            "耗時 {name} {} ms",
            started.elapsed().as_millis()
        )?;
        writeln!(report, "{{\"step\":\"{name}\",\"status\":\"{status}\"}}")?;
    }
    Ok(passed)
}

/// 執行單一工作區指令，參數錯誤時回傳退出碼 2。
///
/// # 錯誤
/// 無法寫入驗證報告時回傳輸出錯誤。
///
/// # 範例
/// ```
/// # fn main() -> std::io::Result<()> {
/// let status = xtask::run(["unknown".into()])?;
/// assert_eq!(status, std::process::ExitCode::from(2));
/// # Ok(())
/// # }
/// ```
pub fn run(args: impl IntoIterator<Item = std::ffi::OsString>) -> io::Result<ExitCode> {
    let mut args = args.into_iter();
    let task = args.next();
    if task.as_deref() == Some(std::ffi::OsStr::new("quick")) {
        return quick::run(args.collect());
    }
    if task.as_deref() == Some(std::ffi::OsStr::new("template")) {
        let name = args.next();
        let destination = args.next();
        if let (Some(name), Some(path), None) = (
            name.as_ref().and_then(|s| s.to_str()),
            destination,
            args.next(),
        ) {
            template::export(
                &workspace_root(&env::current_dir()?)?,
                name,
                Path::new(&path),
            )?;
            return Ok(ExitCode::SUCCESS);
        }
        writeln!(
            io::stderr(),
            "用法 cargo xtask template <minimal|standard> <全新目錄>"
        )?;
        return Ok(ExitCode::from(2));
    }
    if task.as_deref() == Some(std::ffi::OsStr::new("release-plan")) {
        if args.next().is_some() {
            writeln!(io::stderr(), "用法 cargo xtask release-plan")?;
            return Ok(ExitCode::from(2));
        }
        let root = workspace_root(&env::current_dir()?)?;
        let report = release::report(&root)?;
        writeln!(io::stdout().lock(), "{report:#}")?;
        return Ok(ExitCode::SUCCESS);
    }
    if task.as_deref() == Some(std::ffi::OsStr::new("new-module")) {
        let name = args.next();
        if let (Some(name), None) = (name.as_ref().and_then(|s| s.to_str()), args.next()) {
            let root = workspace_root(&env::current_dir()?)?;
            scaffold::create(&root, name)?;
            return Ok(ExitCode::SUCCESS);
        }
        writeln!(io::stderr(), "用法 cargo xtask new-module <模組名稱>")?;
        return Ok(ExitCode::from(2));
    }
    if task.as_deref() == Some(std::ffi::OsStr::new("dev-db")) {
        let action = args.next();
        if args.next().is_some() {
            writeln!(io::stderr(), "用法 cargo xtask dev-db <up|down|env|status>")?;
            return Ok(ExitCode::from(2));
        }
        let root = workspace_root(&env::current_dir()?)?;
        return dev_db::run(&root, action.as_deref().and_then(|s| s.to_str()));
    }
    let Some(steps) = task
        .as_deref()
        .and_then(|s| s.to_str())
        .and_then(plan)
        .filter(|_| args.next().is_none())
    else {
        writeln!(
            io::stderr(),
            "用法 cargo xtask <doctor|check|features|facade-powerset|fmt|lint|test|docs|contracts|audit|templates|exports|template|new-module|dev-db|benchmark|pipeline|soak|coverage|http2|http2-linux|stack|jwt|redis|caddy|auth-e2e|auth-benchmark|auth-linux|postgres-build|postgres|postgres-linux|postgres-local|release-plan|verify>"
        )?;
        return Ok(ExitCode::from(2));
    };
    let measured = matches!(
        task.as_deref().and_then(std::ffi::OsStr::to_str),
        Some("auth-benchmark" | "auth-linux" | "redis" | "jwt" | "http2" | "http2-linux" | "stack")
    );
    run_steps(&steps, measured)
}

fn run_steps(steps: &[Step<'_>], measured: bool) -> io::Result<ExitCode> {
    let source = if measured {
        let root = workspace_root(&env::current_dir()?)?;
        let revision = artifacts::fingerprint(&root)?;
        writeln!(io::stderr(), "measurement-source {revision}")?;
        writeln!(
            io::stderr(),
            "measurement-overrides {}",
            artifacts::build_inputs(&root)?
        )?;
        Some((root, revision))
    } else {
        None
    };
    let passed = verify(steps, execute, io::stdout().lock())?;
    if let Some((root, revision)) = source
        && artifacts::fingerprint(&root)? != revision
    {
        return Err(io::Error::other("量測期間來源改變"));
    }
    Ok(if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
