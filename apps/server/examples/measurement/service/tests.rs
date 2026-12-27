use super::*;

#[test]
fn child_control_frames_check_port_and_stop_marker() -> Result {
    let mut bytes = Vec::new();
    announce_ready(&mut bytes, NonZeroU16::new(0x1234).ok_or("非零連接埠")?)?;
    assert_eq!(bytes, [b'R', 0x12, 0x34]);
    receive_stop(&[1][..])?;
    for bad in [b"".as_slice(), b"\0", b"S"] {
        assert!(receive_stop(bad).is_err());
    }
    Ok(())
}

#[tokio::test]
async fn io_failure_and_expired_parent_cannot_be_reported_as_shutdown() {
    let failure = bounded_io(Instant::now() + Duration::from_secs(1), || {
        Err(io::ErrorKind::BrokenPipe.into())
    })
    .await;
    assert_eq!(
        failure.err().map(|e| e.kind()),
        Some(io::ErrorKind::BrokenPipe)
    );
    let (send, recv) = std::sync::mpsc::sync_channel(1);
    let late = bounded_io(Instant::now(), move || {
        send.send(()).map_err(io::Error::other)
    })
    .await;
    assert_eq!(late.err().map(|e| e.kind()), Some(io::ErrorKind::TimedOut));
    assert_eq!(
        recv.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    );
}
