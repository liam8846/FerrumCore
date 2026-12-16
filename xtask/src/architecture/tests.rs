use super::*;

#[test]
fn postgres_and_exporters_do_not_leak_into_default_or_portable_contracts() {
    for package in [DB, METRICS, MIGRATION, HTTP, OPENAPI, SERVER] {
        for item in [
            POSTGRES,
            "sqlx",
            "sqlx-postgres",
            "metrics-exporter-prometheus",
            "testcontainers",
        ] {
            assert!(!permitted(package, item, &[]));
        }
    }
    for item in ["utoipa", "axum", HTTP, EXAMPLE] {
        assert!(!permitted(POSTGRES, item, &[]));
        assert!(!permitted(METRICS, item, &[]));
    }
}

#[test]
fn transport_metrics_and_business_concerns_stay_out_of_unrelated_crates() {
    for package in [EXAMPLE, OBSERVABILITY, HEALTH] {
        for dependency in [HTTP, "http", "hyper", "tower", "axum", "tokio", "sqlx"] {
            assert!(!permitted(package, dependency, &[]));
        }
    }
    for dependency in [EXAMPLE, FACADE, "sqlx", "metrics", "utoipa"] {
        assert!(!permitted(HTTP, dependency, HTTP_DEPS));
    }
    assert!(permitted(HTTP, "hyper", HTTP_DEPS));
}

#[test]
fn default_facade_excludes_unrelated_dependencies() -> io::Result<()> {
    let tree = "ferrumcore v0.1.0\nferrumcore-kernel v0.1.0\nferrumcore-error v0.1.0\n";
    let expected = [ERROR, KERNEL];
    assert_eq!(verify(FACADE, tree, tree, &expected)?, None);
    let bad = format!("{tree}tokio v1.0.0\n");
    let report = verify(FACADE, tree, &bad, &expected)?.expect("間接依賴違規必須阻擋");
    assert!(report.starts_with("FC-ARC-001"));
    assert!(report.contains("tokio"));
    assert!(verify(FACADE, &bad, &bad, &expected)?.is_some());
    assert!(verify(FACADE, tree, "ferrumcore v0.1.0", &expected)?.is_some());
    Ok(())
}

#[test]
fn malformed_or_incomplete_graphs_are_errors() {
    for tree in ["", "wrong v0.1.0", "ferrumcore v0.1.0\n?", "ferrumcore bad"] {
        assert!(dependencies(FACADE, tree).is_err());
    }
}

#[test]
fn runtime_and_configuration_have_separate_boundaries() {
    assert!(permitted(RUNTIME, "pin-project-lite", &[]));
    assert!(!permitted(RUNTIME, CONFIG, &[]));
    assert!(permitted(CONFIG, VALIDATION, CONFIG_DEPS));
    for package in [CONFIG, VALIDATION] {
        for dependency in [FACADE, RUNTIME, "tokio", "sqlx", "axum"] {
            assert!(!permitted(package, dependency, &[]));
        }
    }
}
