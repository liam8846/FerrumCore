use super::*;

#[test]
fn every_application_and_module_subset_has_a_dependency_expectation() {
    for cases in [APPLICATION, MODULE] {
        let sets = combinations(cases);
        let names: BTreeSet<_> = sets.iter().map(|(name, _)| name).collect();
        let count = if cases == APPLICATION { 9 } else { 6 };
        assert_eq!(names.len(), (1usize << count) - 1 - count);
    }
    let sets = combinations(FACADE);
    assert!(sets.iter().any(|(name, _)| name == "config,runtime"));
    assert!(sets.iter().any(|(name, _)| name.split(',').count() == 16));
}

#[test]
fn independent_facade_features_require_exact_foundation_packages() {
    for (feature, names) in [
        (
            "config",
            &["ferrumcore-config", "ferrumcore-validation"][..],
        ),
        ("validation", &["ferrumcore-validation"]),
        ("health", &["ferrumcore-health"]),
        ("runtime", &["ferrumcore-runtime"]),
        ("observability", &["ferrumcore-observability"]),
    ] {
        let (_, expected) = FACADE
            .iter()
            .find(|(item, _)| *item == Some(feature))
            .expect("必須定義獨立功能");
        let packages = BTreeSet::from_iter(names.iter().copied());
        assert!(mismatches(&packages, expected).is_empty());
        for name in FOUNDATION.iter().flat_map(|group| group.iter().copied()) {
            let mut changed = packages.clone();
            if !changed.remove(name) {
                changed.insert(name);
            }
            assert_eq!(mismatches(&changed, expected), [name]);
        }
    }
}

#[test]
fn facade_auth_accepts_http_without_account_storage_or_passwords() {
    let mut packages = BTreeSet::from_iter(HTTP.iter().copied());
    packages.extend(FOUNDATION.iter().flat_map(|group| group.iter().copied()));
    assert!(mismatches(&packages, &[HTTP]).is_empty());
    packages.extend(["argon2", DATABASE, "ferrumcore-module-auth"]);
    assert_eq!(
        mismatches(&packages, &[HTTP]),
        [DATABASE, "ferrumcore-module-auth", "argon2"]
    );
}

#[test]
fn storage_with_schema_requires_the_driver_and_rejects_password_work() {
    let groups = [HTTP, AUTH, DB, POSTGRES, MIGRATION, SCHEMA];
    let mut packages = BTreeSet::from_iter(groups.iter().flat_map(|group| group.iter().copied()));
    packages.extend(FOUNDATION.iter().flat_map(|group| group.iter().copied()));
    assert!(mismatches(&packages, &groups).is_empty());
    packages.remove(DATABASE);
    packages.insert("argon2");
    assert_eq!(mismatches(&packages, &groups), [DATABASE, "argon2"]);
}

#[test]
fn unselected_transports_and_providers_are_rejected_even_as_transitive_dependencies()
-> io::Result<()> {
    for name in [
        "redis",
        "jsonwebtoken",
        "h2",
        "ferrumcore-jwt",
        "ferrumcore-redis",
    ] {
        let graph = format!("ferrumcore v0.1.0|MIT OR Apache-2.0|\n{name} v1.0.0|MIT| (*)");
        assert_eq!(mismatches(&validate(&graph, false)?.names, &[]), [name]);
    }
    Ok(())
}
