use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Result, wire::Client};

#[cfg(test)]
mod tests;

pub(super) const SOURCE_RATE: u32 = 128;
pub(super) const SOURCE_BURST: u32 = 256;

pub(super) struct Server {
    child: Child,
    address: SocketAddr,
    measured: bool,
}

impl Server {
    pub(super) fn launch(mode: &str, path: &Path) -> Result<Self> {
        let mut command = Command::new(std::env::current_exe()?);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x08000000);
        for (name, _) in std::env::vars_os() {
            if name
                .to_string_lossy()
                .to_ascii_uppercase()
                .starts_with("FERRUM_")
            {
                command.env_remove(name);
            }
        }
        command
            .env("FERRUM_MEASUREMENT_CHILD", mode)
            .env("FERRUM__HTTP__PER_IP_RATE_PER_SEC", SOURCE_RATE.to_string())
            .env("FERRUM__HTTP__PER_IP_BURST", SOURCE_BURST.to_string())
            .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::create_new(path.join("events.jsonl"))?);
        let end = Instant::now() + Duration::from_secs(5);
        let mut child = command.spawn()?;
        let address = match read_ready(&mut child, end) {
            Ok(address) => address,
            Err(error) => {
                stop_child(&mut child)?;
                return Err(error);
            }
        };
        Ok(Self {
            child,
            address,
            measured: matches!(mode, "standard" | "diagnostic"),
        })
    }

    pub(super) fn id(&self) -> u32 {
        self.child.id()
    }

    pub(super) fn address(&self) -> SocketAddr {
        self.address
    }

    pub(super) fn ready(&self) -> Result<Client> {
        let mut socket = Client::open(self.address).map_err(|e| format!("啟動連線 {e}"))?;
        socket
            .ready()
            .map_err(|e| format!("就緒探針 {e}"))?
            .expect_ok()?;
        Ok(socket)
    }

    pub(super) fn finish(mut self, expected: usize) -> Result<Value> {
        let end = Instant::now() + Duration::from_secs(15);
        self.child
            .stdin
            .take()
            .ok_or("缺少停止通道")?
            .write_all(&[1])?;
        loop {
            if let Some(status) = self.child.try_wait()? {
                if !status.success() {
                    return Err("服務未完成排空".into());
                }
                break;
            }
            if Instant::now() >= end {
                return Err("服務關閉逾時".into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let mut bytes = Vec::new();
        self.child
            .stdout
            .take()
            .ok_or("缺少量測輸出")?
            .take(4096)
            .read_to_end(&mut bytes)?;
        let value: Value = serde_json::from_slice(&bytes)?;
        if self.measured
            && (value.get("samples").and_then(Value::as_u64) != Some(expected as u64)
                || value.get("dropped").and_then(Value::as_u64) != Some(0))
        {
            return Err("結束後的樣本數不符或有觀測紀錄遺失".into());
        }
        Ok(value)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if stop_child(&mut self.child).is_err() {
            eprintln!("量測服務程序未能確認結束");
        }
    }
}

fn read_ready(child: &mut Child, end: Instant) -> Result<SocketAddr> {
    let mut pipe = child.stdout.take().ok_or("缺少啟動通道")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let ([marker, high, low], pipe) = std::thread::scope(|scope| -> Result<_> {
        let task = std::thread::Builder::new().spawn_scoped(scope, move || {
            let mut frame = [0u8; 3];
            let result = pipe.read_exact(&mut frame).map(|_| (frame, pipe));
            tx.send(result)
        })?;
        let arrival = rx.recv_timeout(end.saturating_duration_since(Instant::now()));
        if arrival.is_err() {
            stop_child(child)?;
        }
        task.join()
            .map_err(|_| "啟動通道失敗")?
            .map_err(|_| "啟動通道已關閉")?;
        let response = arrival.map_err(|_| "接聽通知逾時")??;
        if Instant::now() >= end {
            return Err("接聽通知逾時".into());
        }
        Ok(response)
    })?;
    let port = u16::from_be_bytes([high, low]);
    if marker != b'R' || port == 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
    }
    child.stdout = Some(pipe);
    Ok(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

fn stop_child(child: &mut Child) -> io::Result<()> {
    drop(child.stdin.take());
    if child.try_wait()?.is_none() {
        if let Err(error) = child.kill()
            && child.try_wait()?.is_none()
        {
            return Err(error);
        }
        child.wait()?;
    }
    Ok(())
}
