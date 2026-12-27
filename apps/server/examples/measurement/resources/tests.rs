use super::*;

#[test]
fn windows_readings_require_exact_unsigned_lines_and_peak_bounds() -> Result {
    let before = windows_sample("1000\r\n2000\r\n100\r\n120\r\n")?;
    let after = windows_sample("21000\n12000\n130\n150\n")?;
    let data = changes(before, after)?;
    assert_eq!(data.get("user_ms"), Some(&json!(2.0)));
    assert_eq!(data.get("kernel_ms"), Some(&json!(1.0)));
    assert_eq!(data.get("cpu_ms"), Some(&json!(3.0)));
    for bad in [
        "noise\n1\n2\n3\n4",
        "1\n2\n3",
        "1\n2\n3\n4\n5",
        "1\n2\n3\n4\n\n",
        "-1\n2\n3\n4",
        "+1\n2\n3\n4",
        " 1\n2\n3\n4",
        "1\n2\n3\n1",
        "1\n2\n0\n1",
        "1\n2\n3\n18446744073709551616",
    ] {
        assert!(windows_sample(bad).is_err());
    }
    Ok(())
}

#[test]
fn backwards_or_incompatible_counters_fail_the_measurement() -> Result {
    for raw in ["0\n2\n3\n4", "1\n1\n3\n4", "1\n2\n3\n3"] {
        assert!(changes(windows_sample("1\n2\n3\n4")?, windows_sample(raw)?).is_err());
    }
    let before = || windows_sample("1\n2\n3\n4");
    let mut invalid = before()?;
    invalid.ticks_per_second = 0;
    assert!(changes(before()?, invalid).is_err());
    let mut changed = before()?;
    changed.ticks_per_second = 100;
    assert!(changes(before()?, changed).is_err());
    Ok(())
}

#[test]
fn procfs_values_need_explicit_kibibytes_and_checked_conversion() -> Result {
    assert_eq!(kibibytes("VmRSS:\t3 kB\nVmHWM: 4 kB", "VmHWM:")?, 4096);
    for raw in [
        "",
        "VmRSS: 2",
        "VmRSS: 1 KiB",
        "VmRSS: 0 kB",
        "VmRSS: 18446744073709551615 kB",
    ] {
        assert!(kibibytes(raw, "VmRSS:").is_err());
    }
    Ok(())
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
fn live_process_reports_memory_and_monotonic_cpu() -> Result {
    let values = host()?;
    assert!(
        values
            .get("memory_bytes")
            .and_then(Value::as_u64)
            .is_some_and(|memory| memory > 0)
    );
    let before = snapshot(std::process::id())?;
    let after = snapshot(std::process::id())?;
    changes(before, after)?;
    Ok(())
}
