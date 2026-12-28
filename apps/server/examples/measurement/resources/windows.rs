use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use super::Result;

pub(super) fn report(script: &str) -> Result<String> {
    let root = PathBuf::from(std::env::var_os("SystemRoot").ok_or("缺少 Windows 系統目錄")?);
    if !root.is_absolute() {
        return Err("Windows 系統目錄無效".into());
    }
    let system = root.join("System32");
    let shell = system.join(r"WindowsPowerShell\v1.0\powershell.exe");
    super::sample_output(
        Command::new(shell)
            .env_clear()
            .env("SystemRoot", &root)
            .env("windir", &root)
            .env("Path", &system)
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command"])
            .arg(format!(
                "$ErrorActionPreference='Stop'; $PSModuleAutoLoadingPreference='None'; {script}"
            ))
            .creation_flags(0x08000000),
    )
}
