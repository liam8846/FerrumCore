use super::*;

#[test]
fn late_or_non_protocol_startup_never_publishes_and_child_is_reaped() -> Result {
    for interval in [Duration::ZERO, Duration::from_secs(5)] {
        let mut command = Command::new(env!("CARGO"));
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
        let mut child = command
            .arg("--version")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let result = read_ready(&mut child, Instant::now() + interval);
        stop_child(&mut child)?;
        assert!(child.try_wait()?.is_some());
        let Err(error) = result else {
            return Err("逾時或非協定的子程序不得發布接聽位址".into());
        };
        if interval.is_zero() {
            assert_eq!(error.to_string(), "接聽通知逾時");
        } else {
            assert_eq!(
                error.downcast_ref::<io::Error>().map(io::Error::kind),
                Some(io::ErrorKind::InvalidData)
            );
        }
    }
    Ok(())
}
