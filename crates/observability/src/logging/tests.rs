use super::*;

#[test]
fn logs_only_contain_allowlisted_fields_and_do_not_bridge_third_party_text()
-> Result<(), Box<dyn std::error::Error>> {
    let (sender, lines) = mpsc::sync_channel(4);
    let queue = Arc::new(sender);
    let output = Output {
        queue: Arc::downgrade(&queue),
        dropped: Arc::new(AtomicU64::new(0)),
    };
    let ids = Identifiers::from_parts(1, [2; 10], [3; 16])?;
    tracing::subscriber::with_default(subscriber(output), || {
        tracing::warn!(target:"foreign", "private sample");
        tracing::info!(target:TARGET,unknown_field="private sample");
        event(
            "reload.failed",
            Some(error_code!("config.invalid_document")),
        );
        request(ids, "health.live", 200, Duration::from_micros(22));
    });
    drop(queue);
    let mut bytes = Vec::new();
    write_lines(lines, &mut bytes)?;
    let actual = String::from_utf8(bytes)?;
    assert!(!actual.contains("private"));
    assert_eq!(actual.lines().count(), 2);
    let last: serde_json::Value =
        serde_json::from_str(actual.lines().last().expect("至少包含一筆請求"))?;
    let fields = last.get("fields").expect("結構化欄位");
    assert_eq!(
        fields.get("status").and_then(serde_json::Value::as_u64),
        Some(200)
    );
    assert_eq!(
        fields.get("trace_id").and_then(serde_json::Value::as_str),
        Some(ids.trace_id().as_str())
    );
    Ok(())
}

#[test]
fn a_full_queue_or_oversized_message_is_dropped_as_a_whole() -> io::Result<()> {
    let (sender, lines) = mpsc::sync_channel(1);
    let queue = Arc::new(sender);
    let output = Output {
        queue: Arc::downgrade(&queue),
        dropped: Arc::new(AtomicU64::new(0)),
    };
    output.make_writer().write_all(&[0; LINE_LIMIT + 1])?;
    output.make_writer().write_all(b"ok")?;
    output.make_writer().write_all(b"full")?;
    assert_eq!(lines.try_recv().expect("只有完整的一筆可用"), b"ok");
    assert_eq!(output.dropped.load(Ordering::Relaxed), 2);
    assert!(lines.try_recv().is_err());
    Ok(())
}

#[test]
fn dropping_guard_without_explicit_flush_drains_worker_safely() -> io::Result<()> {
    let (queue, lines) = mpsc::sync_channel(4);
    let queue = Arc::new(queue);
    let dropped = Arc::new(AtomicU64::new(0));
    let (complete, done) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("ferrum-log-drop-test".into())
        .spawn(move || {
            let mut sink = Vec::new();
            let result = write_lines(lines, &mut sink);
            let _ = complete.send(result);
        })?;
    let guard = LogGuard {
        queue: Some(queue),
        dropped,
        done: Some(done),
        worker: Some(worker),
    };
    drop(guard);
    Ok(())
}

fn emit_sample_module_logs() {
    let span = tracing::info_span!("demo_op", module = "example");
    let _entered = span.enter();
    tracing::info!(module = "example", "safe module event");
}

fn emit_blocked_logs() {
    tracing::info!(target: "custom_module", password = "secret_value", "must drop");
    tracing::info!(target: "custom_module", access_token = "tok", "must drop too");
    tracing::debug!(module = "example", "debug suppressed by default");
}

#[test]
fn module_logs_and_spans_emit_while_forbidden_fields_are_dropped()
-> Result<(), Box<dyn std::error::Error>> {
    let (sender, lines) = mpsc::sync_channel(8);
    let queue = Arc::new(sender);
    let output = Output {
        queue: Arc::downgrade(&queue),
        dropped: Arc::new(AtomicU64::new(0)),
    };
    let options = LogOptions::default().allow_target_prefix("custom_module");
    tracing::subscriber::with_default(subscriber_with(output, options), || {
        emit_sample_module_logs();
        emit_blocked_logs();
    });
    drop(queue);
    let mut bytes = Vec::new();
    write_lines(lines, &mut bytes)?;
    let actual = String::from_utf8(bytes)?;
    assert_eq!(actual.lines().count(), 1, "{actual}");
    assert!(actual.contains("safe module event"));
    assert!(actual.contains("demo_op"));
    assert!(!actual.contains("secret_value"));
    assert!(!actual.contains("must drop"));
    Ok(())
}
