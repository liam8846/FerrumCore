use super::super::Graph;
use super::*;

#[cfg(test)]
mod tests;

fn active(graph: &Graph<'_>, package: &str, feature: &str) -> bool {
    graph
        .features
        .get(package)
        .is_some_and(|enabled| enabled.contains(feature))
}

fn exact(graph: &Graph<'_>, package: &str, expected: &[&str]) -> bool {
    graph.features.get(package).is_some_and(|features| {
        features.len() == expected.len() && expected.iter().all(|item| features.contains(item))
    })
}

pub(super) fn differences(
    graph: &Graph<'_>,
    root: &str,
    selected: Option<&str>,
    expected: &[Dependencies],
) -> Vec<String> {
    let mut invalid = Vec::new();
    let has = |group| expected.contains(&group);
    let (http, redis, jwt, h2) = (has(HTTP), has(REDIS), has(JWT), has(HTTP2));
    let test_support = root == "ferrumcore-http"
        && selected.is_some_and(|items| items.split(',').any(|name| name == "test-support"));
    let files = http || redis || jwt || has(POSTGRES) || has(FILES);
    let tls = redis || has(POSTGRES);
    if !graph.names.contains(root) || active(graph, root, "default") != selected.is_none() {
        invalid.push(format!("{root} 根套件或預設功能不符"));
    }
    for feature in selected
        .into_iter()
        .flat_map(|items| items.split(','))
        .filter(|name| !name.is_empty())
    {
        if !active(graph, root, feature) {
            invalid.push(format!("{root}/{feature} 未啟用"));
        }
    }
    for (package, feature, required) in [
        ("ferrumcore-http", "http2", h2),
        ("hyper", "http2", h2),
        ("hyper", "http1", http),
        ("hyper", "server", http),
        ("ferrumcore-http", "jwt", http && jwt),
        ("ferrumcore-http", "redis", http && redis),
        ("ferrumcore-http", "test-support", test_support),
        ("ferrumcore-jwt", "verify", jwt),
        ("ferrumcore-redis", "driver", redis),
        ("ferrumcore-runtime", "controlled-files", files),
        ("rustix", "fs", files),
        ("rustls", "ring", tls),
        ("rustls", "tls12", tls),
        (
            "ferrumcore-module-auth",
            "postgres",
            has(AUTH) && has(POSTGRES),
        ),
        ("ferrumcore-module-auth", "password", has(PASSWORD)),
        ("ferrumcore-module-auth", "schema", has(AUTH) && has(SCHEMA)),
        (
            "ferrumcore-module-example",
            "migration",
            has(MIGRATION) && has(EXAMPLE),
        ),
        ("ferrumcore-metrics", "prometheus", has(PROMETHEUS)),
        ("sqlx", "postgres", has(POSTGRES)),
        ("sqlx", "tls-rustls-ring-webpki", has(POSTGRES)),
    ] {
        if active(graph, package, feature) != required {
            invalid.push(format!("{package}/{feature} 預期啟用={required}"));
        }
    }
    for (package, required) in [
        ("linux-raw-sys", files),
        ("rustix", files),
        ("rustls", tls),
        ("ring", tls),
    ] {
        if graph.names.contains(package) != required {
            invalid.push(format!("{package} 預期存在={required}"));
        }
    }
    let base64 = graph.versions.contains(&("base64", "0.23.1"));
    if base64 != (jwt || has(PROMETHEUS)) {
        invalid.push("base64 0.23.1 限 JWT 與 Prometheus".to_owned());
    }
    check_drivers(graph, &mut invalid);
    invalid
}

fn check_drivers(graph: &Graph<'_>, invalid: &mut Vec<String>) {
    for (name, version) in [
        ("hyper", "1.13.1"),
        ("h2", "0.4.21"),
        ("redis", "1.8.5"),
        ("jsonwebtoken", "12.0.0"),
        ("ed25519-dalek", "3.0.0"),
    ] {
        if graph
            .versions
            .iter()
            .any(|(package, actual)| *package == name && *actual != version)
        {
            invalid.push(format!("{name} 版本須為 {version}"));
        }
    }
    let guarded: &[(&str, &[&str])] = &[
        ("rustix", &["alloc", "fs", "std"]),
        ("jsonwebtoken", &["rust_crypto"]),
        (
            "redis",
            &[
                "acl",
                "aio",
                "bytes",
                "tls-rustls",
                "tokio-comp",
                "tokio-rustls-comp",
            ],
        ),
        ("ed25519-dalek", &["default", "fast", "pkcs8", "zeroize"]),
    ];
    for &(name, features) in guarded {
        if graph.names.contains(name) && !exact(graph, name, features) {
            invalid.push(format!("{name} 驅動功能不符"));
        }
    }
}
