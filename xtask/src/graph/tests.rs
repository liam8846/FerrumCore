use super::*;

#[test]
fn inactive_lock_records_and_active_drivers_are_distinguishable() -> io::Result<()> {
    let graph = "ferrumcore-db v0.1.0 (workspace)|MIT OR Apache-2.0|postgres\nsqlx-postgres v0.9.1|MIT| (*)\n";
    assert!(validate(graph, false)?.names.contains(DATABASE));
    for driver in ["sqlx-mysql", "sqlx-sqlite", "libsqlite3-sys"] {
        for fixture in [false, true] {
            let invalid = format!("{graph}{driver} v0.1.0|MIT|");
            let error = validate(&invalid, fixture).expect_err("未核准的驅動");
            assert!(error.to_string().contains("FC-DEP-001"));
        }
    }
    Ok(())
}

#[test]
fn license_exceptions_are_versioned_and_scoped_to_tests() {
    for (package, version, license) in [
        ("winx", "0.36.5", "Apache-2.0 WITH LLVM-exception"),
        ("webpki-root-certs", "1.0.12", "CDLA-Permissive-2.0"),
        ("testcontainers", "0.29.2", "MIT OR Apache-2.0"),
    ] {
        assert!(approved(package, version, license, true));
        assert!(!approved(package, version, license, false));
        assert!(!approved(package, "9.0.0", license, true));
    }
    for (name, version, license) in [
        ("arcstr", "1.2.0", "Apache-2.0 OR MIT OR Zlib"),
        (
            "rustix",
            "1.1.7",
            "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
        ),
        (
            "linux-raw-sys",
            "0.12.1",
            "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
        ),
        ("fiat-crypto", "0.3.0", "MIT OR Apache-2.0 OR BSD-1-Clause"),
    ] {
        assert!(approved(name, version, license, false));
        assert!(!approved(name, "9.0.0", license, false));
        assert!(!approved(name, version, "unknown", false));
    }
    assert!(approved("xxhash-rust", "0.8.21", "BSL-1.0", false));
    assert!(!approved("xxhash-rust", "0.8.22", "BSL-1.0", false));
    assert!(!approved("other", "0.8.21", "BSL-1.0", false));
    assert!(!approved("other", "1.0.12", "CDLA-Permissive-2.0", true));
    assert!(!approved("ring", "1.0.0", "MIT", true));
    for line in [
        "",
        "invalid",
        "unknown v1.0|",
        "unknown v1.0||",
        "unknown v1.0|MIT|invalid||",
        "unknown v1.0|MIT|,bad",
        "other v1.0|MIT AND Unknown",
        "other v1.0|MIT AND Unknown|",
        "dependency v1|CC0-1.0",
        "dependency v1|CC0-1.0|",
    ] {
        assert!(validate(line, false).is_err());
    }
}
