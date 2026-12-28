use super::*;
use proptest::prelude::*;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;

#[tokio::test(start_paused = true)]
async fn unrelated_flush_does_not_extend_the_socket_write_deadline() -> io::Result<()> {
    let (_peer, socket) = tokio::io::duplex(1);
    let mut stream = Limited::new(socket);
    stream.write_all(&[1]).await?;
    let start = Instant::now();
    let blocked =
        Pin::new(&mut stream).poll_write(&mut Context::from_waker(std::task::Waker::noop()), &[2]);
    assert!(blocked.is_pending());
    tokio::time::advance(Duration::from_secs(4)).await;
    stream.flush().await?;
    let error = stream.write_all(&[2]).await.expect_err("底層寫入仍阻塞");
    assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    assert_eq!(start.elapsed(), Duration::from_secs(5));
    Ok(())
}

const SETTINGS: [u8; 9] = [0, 0, 0, 4, 0, 0, 0, 0, 0];

fn initial() -> Budget {
    let mut budget = Budget::new();
    budget.consume(&[0; 24]).expect("前言交由 Hyper 驗證");
    budget.consume(&SETTINGS).expect("設定框架");
    budget
}

#[test]
fn rejects_oversized_frames_and_excessive_control_traffic() {
    let mut state = initial();
    assert!(state.consume(&[0, 64, 1, 0, 0, 0, 0, 0, 1]).is_err());
    let mut state = initial();
    for _ in 0..127 {
        assert!(state.consume(&SETTINGS).is_ok());
    }
    assert!(state.consume(&SETTINGS).is_err());
}

#[tokio::test(start_paused = true)]
async fn data_and_control_frames_share_the_per_second_ceiling() {
    let mut state = initial();
    let data = [0, 0, 0, 0, 0, 0, 0, 0, 1];
    for _ in 1..2048 {
        assert!(state.consume(&data).is_ok());
    }
    assert!(state.consume(&data).is_err());
    let mut state = initial();
    for _ in 1..2048 {
        assert!(state.consume(&data).is_ok());
    }
    tokio::time::advance(Duration::from_secs(1)).await;
    assert!(state.consume(&data).is_ok());
    assert_eq!((state.count, state.control), (1, 0));
}

#[test]
fn continuations_cannot_escape_the_aggregate_header_budget() {
    let mut state = initial();
    state.consume(&[0, 64, 0, 1, 0, 0, 0, 0, 1]).expect("首段");
    state.consume(&[0; 16384]).expect("完整負載");
    assert!(state.consume(&[0, 0, 1, 9, 4, 0, 0, 0, 1]).is_err());
    let mut state = initial();
    state.consume(&[0, 0, 0, 1, 0, 0, 0, 0, 1]).expect("首段");
    for _ in 0..3 {
        state.consume(&[0, 0, 0, 9, 0, 0, 0, 0, 1]).expect("接續段");
    }
    assert!(state.consume(&[0, 0, 0, 9, 4, 0, 0, 0, 1]).is_err());
}

#[tokio::test(start_paused = true)]
async fn partial_preface_expires_without_more_input() {
    let (socket, _peer) = tokio::io::duplex(64);
    let mut stream = Limited::new(socket);
    let err = stream.read_u8().await.expect_err("未完成前言不可無限等待");
    assert_eq!(err.kind(), io::ErrorKind::TimedOut);
}

proptest! {
    #[test]
    fn segmentation_does_not_change_a_valid_budget(chunk in 1usize..128,size in 0usize..16385){
        let mut input=vec![0;24];
        input.extend(SETTINGS);
        input.extend([0,(size>>8) as u8,size as u8,1,4,0,0,0,1]);
        input.resize(input.len()+size,0);
        let mut state=Budget::new();
        for bytes in input.chunks(chunk){prop_assert!(state.consume(bytes).is_ok());}
        prop_assert!(!state.pending());
        prop_assert_eq!(state.completed,2);
    }
}
