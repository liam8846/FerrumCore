use serde_json::{Value, json};

use super::Result;

#[cfg(test)]
#[path = "resources/tests.rs"]
mod tests;
#[cfg(windows)]
#[path = "resources/windows.rs"]
mod windows;

#[cfg(any(windows, target_os = "linux"))]
fn sample_output(program: &mut std::process::Command) -> Result<String> {
    use std::io::Read;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let timeout_secs = if cfg!(windows) { 15 } else { 5 };
    let end = Instant::now() + Duration::from_secs(timeout_secs);
    let mut child = program
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        let left = end.saturating_duration_since(Instant::now());
        if left.is_zero() {
            child.kill()?;
            child.wait()?;
            return Err("資源取樣逾時".into());
        }
        std::thread::sleep(left.min(Duration::from_millis(5)));
    };
    if !status.success() || Instant::now() >= end {
        return Err("資源取樣未完成".into());
    }
    let mut data = String::new();
    child
        .stdout
        .take()
        .ok_or("沒有資源讀數")?
        .take(257)
        .read_to_string(&mut data)?;
    if data.len() > 256 {
        return Err("資源取樣超出長度".into());
    }
    Ok(data)
}

#[derive(Default)]
pub(super) struct Usage {
    user: u64,
    kernel: u64,
    ticks_per_second: u64,
    rss: u64,
    peak: u64,
}

impl Usage {
    fn valid(&self) -> bool {
        self.ticks_per_second != 0 && self.rss != 0 && self.peak >= self.rss
    }
}

pub(super) fn changes(before: Usage, after: Usage) -> Result<Value> {
    if !cfg!(any(windows, target_os = "linux"))
        && before.ticks_per_second == 0
        && after.ticks_per_second == 0
    {
        return Ok(
            json!({"cpu_ms":null,"rss_start_bytes":null,"rss_end_bytes":null,"peak_rss_bytes":null}),
        );
    }
    if !before.valid()
        || !after.valid()
        || after.ticks_per_second != before.ticks_per_second
        || after.peak < before.peak
    {
        return Err("資源讀數無效或不連續".into());
    }
    let elapsed = |first: u64, last: u64| {
        last.checked_sub(first)
            .map(|ticks| ticks as f64 * 1000.0 / after.ticks_per_second as f64)
            .ok_or("CPU 計數倒退")
    };
    let user = elapsed(before.user, after.user)?;
    let kernel = elapsed(before.kernel, after.kernel)?;
    Ok(json!({
        "cpu_ms":user+kernel,"user_ms":user,"kernel_ms":kernel,"ticks_per_second":after.ticks_per_second,
        "rss_start_bytes":before.rss,"rss_end_bytes":after.rss,"peak_rss_bytes":after.peak
    }))
}

#[cfg(windows)]
pub(super) fn host() -> Result<Value> {
    let raw = windows::report(
        "[void][Reflection.Assembly]::Load('Microsoft.VisualBasic, Version=10.0.0.0, Culture=neutral, PublicKeyToken=b03f5f7f11d50a3a'); [Microsoft.VisualBasic.Devices.ComputerInfo]::new().TotalPhysicalMemory",
    )?;
    let memory = number(raw.trim_end_matches(['\n', '\r']))?;
    if memory == 0 {
        return Err("實體記憶體讀數無效".into());
    }
    Ok(json!({"memory_bytes":memory,"cpu":std::env::var("PROCESSOR_IDENTIFIER").ok()}))
}

#[cfg(target_os = "linux")]
pub(super) fn host() -> Result<Value> {
    let data = std::fs::read_to_string("/proc/cpuinfo")?;
    let cpu = data
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| matches!(name.trim(), "model name" | "Hardware" | "CPU implementer"))
        .map(|(_, value)| value.trim());
    let memory = kibibytes(&std::fs::read_to_string("/proc/meminfo")?, "MemTotal:")?;
    let limit = |path: &str| {
        std::fs::read_to_string(path)
            .ok()
            .map(|v| v.trim().to_owned())
    };
    Ok(
        json!({"memory_bytes":memory,"cpu":cpu,"cgroup_cpu":limit("/sys/fs/cgroup/cpu.max"),
        "cgroup_memory":limit("/sys/fs/cgroup/memory.max")}),
    )
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn host() -> Result<Value> {
    Ok(json!({"cpu":null,"memory_bytes":null}))
}

#[cfg(any(windows, target_os = "linux", test))]
fn number(raw: &str) -> Result<u64> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err("非預期的資源數值欄位".into());
    }
    Ok(raw.parse()?)
}

#[cfg(any(windows, test))]
fn windows_sample(data: &str) -> Result<Usage> {
    let mut lines = data.lines();
    let mut next = || number(lines.next().ok_or("缺少資源讀數")?);
    let usage = Usage {
        user: next()?,
        kernel: next()?,
        ticks_per_second: 10_000_000,
        rss: next()?,
        peak: next()?,
    };
    if lines.next().is_some() || !usage.valid() {
        return Err("Windows 計數欄位或工作集無效".into());
    }
    Ok(usage)
}

#[cfg(windows)]
pub(super) fn snapshot(pid: u32) -> Result<Usage> {
    let command = format!(
        "$p=[Diagnostics.Process]::GetProcessById({pid}); $p.UserProcessorTime.Ticks; $p.PrivilegedProcessorTime.Ticks; $p.WorkingSet64; $p.PeakWorkingSet64"
    );
    windows_sample(&windows::report(&command)?)
}

#[cfg(any(target_os = "linux", test))]
fn kibibytes(status: &str, name: &str) -> Result<u64> {
    let mut parts = status
        .lines()
        .find_map(|line| line.strip_prefix(name))
        .ok_or("沒有記憶體欄位")?
        .split_ascii_whitespace();
    let amount = number(parts.next().ok_or("沒有記憶體數值")?)?;
    if amount == 0 || parts.next() != Some("kB") || parts.next().is_some() {
        return Err("記憶體單位或容量無效".into());
    }
    amount
        .checked_mul(1024)
        .ok_or_else(|| "記憶體讀數溢位".into())
}

#[cfg(target_os = "linux")]
pub(super) fn snapshot(pid: u32) -> Result<Usage> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status"))?;
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat"))?;
    let mut fields = stat
        .rsplit_once(')')
        .ok_or("作業狀態格式無效")?
        .1
        .split_ascii_whitespace()
        .skip(11);
    Ok(Usage {
        user: number(fields.next().ok_or("沒有使用者 CPU 讀數")?)?,
        kernel: number(fields.next().ok_or("沒有核心 CPU 讀數")?)?,
        ticks_per_second: number(
            sample_output(std::process::Command::new("getconf").arg("CLK_TCK"))?
                .trim_end_matches(['\n', '\r']),
        )?,
        rss: kibibytes(&status, "VmRSS:")?,
        peak: kibibytes(&status, "VmHWM:")?,
    })
}

#[cfg(not(any(windows, target_os = "linux")))]
pub(super) fn snapshot(_: u32) -> Result<Usage> {
    Ok(Usage::default())
}
