use serde_json::{Value, json};

use super::Result;

#[derive(Default)]
pub(super) struct Usage {
    cpu_ms: Option<f64>,
    rss: Option<u64>,
    peak: Option<u64>,
}

pub(super) fn changes(before: Usage, after: Usage) -> Value {
    let cpu = before.cpu_ms.zip(after.cpu_ms).map(|(a, b)| b - a);
    json!({"cpu_ms":cpu,"rss_start_bytes":before.rss,"rss_end_bytes":after.rss,"peak_rss_bytes":after.peak})
}

#[cfg(windows)]
pub(super) fn cpu() -> Option<String> {
    std::env::var("PROCESSOR_IDENTIFIER").ok()
}

#[cfg(not(windows))]
pub(super) fn cpu() -> Option<String> {
    std::fs::read_to_string("/proc/cpuinfo")
        .ok()?
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim() == "model name")
        .map(|(_, model)| model.trim().to_owned())
}

#[cfg(windows)]
pub(super) fn snapshot(pid: u32) -> Result<Usage> {
    use std::os::windows::process::CommandExt;
    let command = format!(
        "$p=Get-Process -Id {pid} -ErrorAction Stop; $p.TotalProcessorTime.Ticks; $p.WorkingSet64; $p.PeakWorkingSet64"
    );
    let report = std::process::Command::new("powershell.exe")
        .args(["-NonInteractive", "-Command", &command])
        .creation_flags(0x08000000)
        .output()?;
    if !report.status.success() {
        return Err("無法量測 Windows 處理程序".into());
    }
    let data = String::from_utf8(report.stdout)?;
    let mut numbers = data
        .lines()
        .filter_map(|line| line.trim().parse::<u64>().ok());
    Ok(Usage {
        cpu_ms: Some(numbers.next().ok_or("沒有 CPU 讀數")? as f64 / 10_000.0),
        rss: Some(numbers.next().ok_or("沒有 RSS 讀數")?),
        peak: Some(numbers.next().ok_or("沒有峰值讀數")?),
    })
}

#[cfg(target_os = "linux")]
pub(super) fn snapshot(pid: u32) -> Result<Usage> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let read = |name: &str| {
        status
            .lines()
            .find_map(|line| line.strip_prefix(name))
            .and_then(|line| line.split_ascii_whitespace().next())
            .and_then(|s| s.parse::<u64>().ok())
            .and_then(|kilobytes| kilobytes.checked_mul(1024))
    };
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let mut fields = stat
        .rsplit_once(')')
        .ok_or("作業狀態格式無效")?
        .1
        .split_ascii_whitespace()
        .skip(11);
    let user = fields.next().ok_or("沒有使用者 CPU 讀數")?.parse::<u64>()?;
    let kernel = fields.next().ok_or("沒有核心 CPU 讀數")?.parse::<u64>()?;
    let ticks = super::output("getconf", &["CLK_TCK"])?.parse::<u64>()?;
    Ok(Usage {
        cpu_ms: Some((user + kernel) as f64 * 1000.0 / ticks as f64),
        rss: read("VmRSS:"),
        peak: read("VmHWM:"),
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn snapshot(_: u32) -> Result<Usage> {
    Ok(Usage::default())
}
