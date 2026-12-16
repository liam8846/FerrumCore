use super::*;

#[test]
fn scaffold_creates_valid_module_and_rejects_duplicates_or_bad_names() -> io::Result<()> {
    for invalid in [
        "",
        "a",
        "BadName",
        "user_profile",
        "bad--name",
        "bad-",
        "example",
        "health",
        &"a".repeat(33),
    ] {
        let root = std::env::temp_dir().join("ferrum-scaffold-unused");
        let err = create(&root, invalid).expect_err("非法模組名稱應拒絕");
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput, "{invalid}");
    }

    let parent = std::env::temp_dir().canonicalize()?;
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let root = parent.join(format!("ferrum-scaffold-{}-{nonce}", std::process::id()));
    fs::create_dir(&root)?;

    create(&root, "user-orders")?;
    let module_dir = root.join("modules/user-orders");
    for file in ["Cargo.toml", "README.md", "src/lib.rs", "src/tests.rs"] {
        assert!(module_dir.join(file).is_file(), "{file}");
    }
    let cargo = fs::read_to_string(module_dir.join("Cargo.toml"))?;
    assert!(cargo.contains("name = \"ferrumcore-module-user-orders\""));
    assert!(cargo.contains("name = \"ferrum_module_user_orders\""));

    let lib_rs = fs::read_to_string(module_dir.join("src/lib.rs"))?;
    assert!(lib_rs.contains("\"user_orders\".parse()?"));
    assert!(!lib_rs.contains("unsafe {"));
    assert!(!lib_rs.lines().any(|line| {
        let trimmed = line.trim_start();
        (trimmed.starts_with("//") && !trimmed.starts_with("///") && !trimmed.starts_with("//!"))
            || trimmed.contains("/*")
    }));

    let duplicate = create(&root, "user-orders").expect_err("不可覆寫既有模組");
    assert_eq!(duplicate.kind(), io::ErrorKind::AlreadyExists);

    fs::remove_dir_all(root)
}
