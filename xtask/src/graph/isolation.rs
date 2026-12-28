use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::Path;

use super::{DATABASE, tree, validate};

mod features;
mod groups;
mod matrix;

#[cfg(test)]
mod tests;

type Dependencies = &'static [&'static str];
type Case = (Option<&'static str>, &'static [Dependencies]);

const CONFIG: Dependencies = &["ferrumcore-config"];
const VALIDATION: Dependencies = &["ferrumcore-validation"];
const RUNTIME: Dependencies = &["ferrumcore-runtime"];
const HEALTH: Dependencies = &["ferrumcore-health"];
const OBSERVABILITY: Dependencies = &["ferrumcore-observability"];
const FOUNDATION: &[Dependencies] = &[CONFIG, VALIDATION, RUNTIME, HEALTH, OBSERVABILITY];
const HTTP: Dependencies = &["ferrumcore-http", "axum", "hyper", "hyper-util"];
const DB: Dependencies = &["ferrumcore-db"];
const POSTGRES: Dependencies = &["ferrumcore-db-postgres", "sqlx", DATABASE];
const MIGRATION: Dependencies = &["ferrumcore-migration"];
const AUTH: Dependencies = &["ferrumcore-module-auth"];
const PASSWORD: Dependencies = &["argon2"];
const SCHEMA: Dependencies = &["ferrumcore-openapi", "utoipa"];
const METRICS: Dependencies = &["ferrumcore-metrics", "metrics"];
const PROMETHEUS: Dependencies = &["metrics-exporter-prometheus"];
const EXAMPLE: Dependencies = &["ferrumcore-module-example"];
const HTTP2: Dependencies = &["h2"];
const JWT_BASE: Dependencies = &["ferrumcore-jwt"];
const JWT: Dependencies = &["jsonwebtoken", "ed25519-dalek", "fiat-crypto"];
const REDIS_BASE: Dependencies = &["ferrumcore-redis"];
const REDIS: Dependencies = &["redis", "tokio-rustls", "xxhash-rust", "arcstr"];
const FILES: Dependencies = &["rustix", "linux-raw-sys"];
const EXCLUDED: Dependencies = &[
    "fred",
    "jwt-simple",
    "testcontainers",
    "openssl-sys",
    "aws-lc-rs",
    "aws-lc-sys",
];

const FACADE: &[Case] = &[
    (None, &[]),
    (Some(""), &[]),
    (Some("redis"), &[REDIS]),
    (Some("jwt"), &[JWT]),
    (Some("config"), &[CONFIG, VALIDATION]),
    (Some("runtime"), &[RUNTIME]),
    (Some("validation"), &[VALIDATION]),
    (Some("health"), &[HEALTH]),
    (Some("observability"), &[OBSERVABILITY]),
    (Some("config,runtime,health,observability"), FOUNDATION),
    (Some("http"), &[HTTP]),
    (Some("http2"), &[HTTP, HTTP2]),
    (Some("auth"), &[HTTP]),
    (Some("db"), &[DB]),
    (Some("migration"), &[MIGRATION]),
    (Some("postgres"), &[DB, POSTGRES, MIGRATION]),
    (Some("openapi"), &[HTTP, SCHEMA]),
    (Some("metrics"), &[METRICS]),
    (Some("prometheus"), &[METRICS, PROMETHEUS]),
    (
        Some("auth,postgres,prometheus,openapi"),
        &[HTTP, DB, POSTGRES, MIGRATION, METRICS, PROMETHEUS, SCHEMA],
    ),
];

const MODULE: &[Case] = &[
    (None, &[AUTH]),
    (Some(""), &[AUTH]),
    (Some("password"), &[AUTH, PASSWORD]),
    (Some("migration"), &[AUTH, MIGRATION]),
    (Some("postgres"), &[AUTH, DB, POSTGRES, MIGRATION]),
    (Some("schema"), &[AUTH, HTTP, SCHEMA]),
    (
        Some("http"),
        &[AUTH, DB, POSTGRES, MIGRATION, PASSWORD, HTTP],
    ),
    (
        Some("openapi"),
        &[AUTH, DB, POSTGRES, MIGRATION, PASSWORD, HTTP, SCHEMA],
    ),
];

const HTTP_ONLY: &[Case] = &[
    (None, &[HTTP]),
    (Some(""), &[HTTP]),
    (Some("redis"), &[HTTP, REDIS]),
    (Some("jwt"), &[HTTP, JWT]),
    (Some("redis,jwt"), &[HTTP, REDIS, JWT]),
    (Some("http2"), &[HTTP, HTTP2]),
    (Some("redis,http2"), &[HTTP, REDIS, HTTP2]),
    (Some("jwt,http2"), &[HTTP, JWT, HTTP2]),
    (Some("redis,jwt,http2"), &[HTTP, REDIS, JWT, HTTP2]),
    (Some("test-support"), &[HTTP]),
];
const BASIC: &[Case] = &[
    (None, &[HTTP]),
    (Some(""), &[HTTP]),
    (Some("example"), &[HTTP, EXAMPLE]),
];

const APPLICATION: &[Case] = &[
    (Some("http2"), &[HTTP, HTTP2]),
    (Some("jwt"), &[HTTP, JWT]),
    (Some("redis"), &[HTTP, REDIS]),
    (
        Some("example,postgres"),
        &[HTTP, EXAMPLE, DB, POSTGRES, MIGRATION],
    ),
    (Some("postgres"), &[HTTP, DB, POSTGRES, MIGRATION]),
    (Some("metrics"), &[HTTP, METRICS, PROMETHEUS]),
    (Some("openapi"), &[HTTP, SCHEMA]),
    (Some("auth-storage"), &[HTTP, AUTH, DB, POSTGRES, MIGRATION]),
    (
        Some("auth,metrics,openapi"),
        &[
            HTTP, AUTH, DB, POSTGRES, MIGRATION, PASSWORD, METRICS, PROMETHEUS, SCHEMA,
        ],
    ),
    (
        Some("auth-storage,openapi"),
        &[HTTP, AUTH, DB, POSTGRES, MIGRATION, SCHEMA],
    ),
    (
        Some("auth"),
        &[HTTP, AUTH, DB, POSTGRES, MIGRATION, PASSWORD],
    ),
    (
        Some("auth,openapi"),
        &[HTTP, AUTH, DB, POSTGRES, MIGRATION, PASSWORD, SCHEMA],
    ),
    (
        Some("example,metrics,openapi"),
        &[HTTP, EXAMPLE, METRICS, PROMETHEUS, SCHEMA],
    ),
    (
        Some("example,auth,metrics,openapi"),
        &[
            HTTP, EXAMPLE, AUTH, DB, POSTGRES, MIGRATION, PASSWORD, METRICS, PROMETHEUS, SCHEMA,
        ],
    ),
];

const EXAMPLE_CASES: &[Case] = &[
    (None, &[EXAMPLE, VALIDATION]),
    (Some(""), &[EXAMPLE, VALIDATION]),
    (Some("migration"), &[EXAMPLE, VALIDATION, MIGRATION]),
];
const METRIC_CASES: &[Case] = &[
    (None, &[METRICS]),
    (Some(""), &[METRICS]),
    (Some("prometheus"), &[METRICS, PROMETHEUS]),
];
const REDIS_CASES: &[Case] = &[
    (None, &[REDIS_BASE]),
    (Some(""), &[REDIS_BASE]),
    (Some("driver"), &[REDIS]),
];
const VERIFIER: &[Case] = &[
    (None, &[JWT_BASE]),
    (Some(""), &[JWT_BASE]),
    (Some("verify"), &[JWT]),
];
const LIFECYCLE: &[Case] = &[
    (None, &[RUNTIME]),
    (Some(""), &[RUNTIME]),
    (Some("controlled-files"), &[RUNTIME, FILES]),
];

pub(super) fn check(root: &Path) -> io::Result<bool> {
    matrix::inventory(root)?;
    let mut checked = matrix::platforms(root)?;
    let mut failed = 0;
    for (manifest, name, cases) in [
        ("Cargo.toml", "ferrumcore", FACADE),
        ("Cargo.toml", "ferrumcore-http", HTTP_ONLY),
        ("Cargo.toml", "ferrumcore-redis", REDIS_CASES),
        ("Cargo.toml", "ferrumcore-jwt", VERIFIER),
        ("Cargo.toml", "ferrumcore-runtime", LIFECYCLE),
        ("Cargo.toml", "ferrumcore-module-example", EXAMPLE_CASES),
        ("Cargo.toml", "ferrumcore-metrics", METRIC_CASES),
        ("Cargo.toml", "ferrumcore-module-auth", MODULE),
        ("templates/minimal/Cargo.toml", "ferrumcore-minimal", BASIC),
        ("Cargo.toml", "ferrumcore-server", BASIC),
        ("Cargo.toml", "ferrumcore-server", APPLICATION),
        (
            "templates/standard/Cargo.toml",
            "ferrumcore-standard",
            BASIC,
        ),
        (
            "templates/standard/Cargo.toml",
            "ferrumcore-standard",
            APPLICATION,
        ),
    ] {
        for &case in cases {
            checked += 1;
            if !check_case(root, manifest, name, case)? {
                failed += 1;
            }
        }
    }
    for (manifest, name, cases) in [
        ("Cargo.toml", "ferrumcore", FACADE),
        ("Cargo.toml", "ferrumcore-module-auth", MODULE),
        ("Cargo.toml", "ferrumcore-server", APPLICATION),
        (
            "templates/standard/Cargo.toml",
            "ferrumcore-standard",
            APPLICATION,
        ),
    ] {
        let sets = combinations(cases);
        checked += sets.len();
        let groups = groups::partition(root, manifest, name, sets)?;
        failed += check_subsets(root, manifest, name, &groups)?;
    }
    writeln!(
        io::stderr(),
        "依賴隔離檢查共 {checked} 組，失敗 {failed} 組"
    )?;
    Ok(failed == 0)
}

fn check_subsets(
    root: &Path,
    manifest: &str,
    name: &str,
    sets: &[groups::Group],
) -> io::Result<usize> {
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get().min(4));
    std::thread::scope(|scope| {
        let mut jobs = Vec::new();
        for group in sets.chunks(sets.len().div_ceil(workers).max(1)) {
            let job = std::thread::Builder::new().spawn_scoped(scope, move || {
                let mut failed = 0;
                for cases in group {
                    failed += cases.check(root, manifest, name)?;
                }
                Ok::<usize, io::Error>(failed)
            })?;
            jobs.push(job);
        }
        let mut failed = 0;
        for job in jobs {
            failed += job
                .join()
                .map_err(|_| io::Error::other("依賴隔離工作異常結束"))??;
        }
        Ok(failed)
    })
}

use matrix::combinations;
pub(super) use matrix::exhaustive;

fn check_case(
    root: &Path,
    manifest: &str,
    name: &str,
    case: (Option<&str>, &[Dependencies]),
) -> io::Result<bool> {
    let graph = tree(root, manifest, Some(name), case.0, "all")?;
    let packages = validate(&graph, false)?;
    check_rules(&packages, name, case)
}

fn check_rules(
    packages: &super::Graph<'_>,
    name: &str,
    case: (Option<&str>, &[Dependencies]),
) -> io::Result<bool> {
    let (features, expected) = case;
    let differences = mismatches(&packages.names, expected);
    let invalid = features::differences(packages, name, features, expected);
    let (code, label) = match features {
        None => ("FC-DEP-003", "預設"),
        Some("") => ("FC-DEP-005", "無預設功能"),
        Some(value) => ("FC-DEP-005", value),
    };
    for dependency in &differences {
        let reason = if packages.names.contains(dependency) {
            "意外引入"
        } else {
            "缺少"
        };
        writeln!(io::stderr(), "{code} {name} {label} {reason} {dependency}")?;
    }
    for detail in &invalid {
        writeln!(io::stderr(), "FC-DEP-006 {name} {label} {detail}")?;
    }
    Ok(differences.is_empty() && invalid.is_empty())
}

fn mismatches(packages: &BTreeSet<&str>, expected: &[Dependencies]) -> Vec<&'static str> {
    [
        HTTP,
        DB,
        POSTGRES,
        MIGRATION,
        AUTH,
        PASSWORD,
        SCHEMA,
        METRICS,
        PROMETHEUS,
        EXAMPLE,
        REDIS_BASE,
        REDIS,
        JWT_BASE,
        JWT,
        HTTP2,
        EXCLUDED,
        CONFIG,
        VALIDATION,
        RUNTIME,
        HEALTH,
        OBSERVABILITY,
    ]
    .into_iter()
    .flat_map(|group| {
        let required = expected.contains(&group)
            || (group == REDIS_BASE && expected.contains(&REDIS))
            || (group == JWT_BASE && expected.contains(&JWT))
            || (expected.contains(&HTTP) && FOUNDATION.contains(&group))
            || (group == RUNTIME
                && [POSTGRES, REDIS, JWT]
                    .iter()
                    .any(|driver| expected.contains(driver)));
        group
            .iter()
            .copied()
            .filter(move |name| packages.contains(name) != required)
    })
    .collect()
}
