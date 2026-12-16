use super::*;

#[test]
fn action_parser_accepts_only_declared_subcommands() {
    assert_eq!(Action::parse(Some("up")), Some(Action::Up));
    assert_eq!(Action::parse(Some("down")), Some(Action::Down));
    assert_eq!(Action::parse(Some("env")), Some(Action::Env));
    assert_eq!(Action::parse(Some("status")), Some(Action::Status));
    assert_eq!(Action::parse(None), None);
    assert_eq!(Action::parse(Some("reset")), None);
}

#[test]
fn dev_dir_and_cleanup_protect_workspace_boundaries() -> io::Result<()> {
    let root = super::super::workspace_root(&std::env::current_dir()?)?;
    let dir = dev_dir(&root)?;
    assert_eq!(dir, root.join("target").join("dev-db"));
    assert!(dev_dir(&root.join("crates")).is_err());

    let outside = std::env::temp_dir().join("ferrum-not-dev-db");
    fs::create_dir_all(&outside)?;
    let rejected = safe_cleanup_dir(&root, &outside);
    let _ = fs::remove_dir_all(&outside);
    assert!(rejected.is_err());
    Ok(())
}

#[test]
fn render_env_emits_paths_without_inline_secrets() {
    let dir = Path::new("E:/FerrumCore/target/dev-db");
    let script = render_env(dir);
    assert!(script.contains("FERRUM_DB_PORT = '54329'"));
    assert!(script.contains("FERRUM_DB_NAME = 'ferrum_dev'"));
    assert!(script.contains("FERRUM_DB_CA_FILE"));
    assert!(script.contains("FERRUM_DB_MIGRATOR_PASSWORD_FILE"));
    assert!(script.contains("FERRUM_DB_SERVICE_PASSWORD_FILE"));
    assert!(script.contains("export FERRUM_POSTGRES='required'"));
    assert!(!script.contains("admin.pass"));
}
