use super::*;

#[tokio::test]
async fn cancelled_flight_discards_the_slot_and_records_only_submitted_commands() {
    let stats = RedisStats::default();
    let retained = stats.clone();
    let mut slot = Slot {
        connection: None,
        retry_at: Instant::now(),
    };
    for (submitted, failures) in [(false, 0), (true, 1), (true, 2)] {
        let started = Instant::now();
        let (enter, wait) = tokio::sync::oneshot::channel();
        {
            let attempt = async {
                let _flight = Flight {
                    slot: &mut slot,
                    stats: &stats.0,
                    submitted,
                    confirmed: false,
                };
                enter.send(()).expect("進入受控操作");
                std::future::pending::<()>().await;
            };
            assert!(tokio::select! {
                entered = wait => entered.is_ok(),
                () = attempt => false,
            });
        }
        assert!(slot.retry_at >= started + BREAK);
        assert!(slot.connection.is_none());
        assert_eq!(retained.counts(), (0, failures));
    }
    drop(stats);
    assert_eq!(retained.counts(), (0, 2));
}
