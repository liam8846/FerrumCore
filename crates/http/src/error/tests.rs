use super::*;

#[test]
fn public_diagnostics_keep_error_identity_without_private_causes() {
    use ServerError::*;
    for (error, code) in [
        (Io(std::io::Error::other("private")), "server.io"),
        (InvalidRoute, "server.invalid_route"),
        (RestartRequired, "server.restart_required"),
        (Unstable, "server.unstable_source"),
        (Argument, "server.argument"),
        (Dependency, "server.dependency"),
        (State, "server.invalid_state"),
        (Shutdown, "server.shutdown_timeout"),
    ] {
        assert_eq!(error.code().as_str(), code);
        assert!(!format!("{error:?} {error}").contains("private"));
    }
}

#[test]
fn lower_layers_retain_their_specific_contract() {
    let kernel = ferrum_kernel::KernelError::InvalidModuleId;
    assert_eq!(ServerError::from(kernel).code(), kernel.metadata().code());
    let runtime = ferrum_runtime::RuntimeError::Closed;
    let code = runtime.metadata().code();
    assert_eq!(ServerError::from(runtime).code(), code);
    let config = ferrum_config::Loader::default()
        .port(0)
        .err()
        .expect("無效的連接埠");
    let code = config.metadata().code();
    assert_eq!(ServerError::from(config).code(), code);
}
