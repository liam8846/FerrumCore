use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::Value;

use super::{Result, wire::Client};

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
            .env("FERRUM__HTTP__PER_IP_RATE_PER_SEC", "128")
            .env("FERRUM__HTTP__PER_IP_BURST", "256")
            .env("FERRUM__MODULES__EXAMPLE__ENABLED", "true")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(File::create_new(path.join("events.jsonl"))?);
        let mut child = command.spawn()?;
        let address = match read_ready(&mut child) {
            Ok(address) => address,
            Err(error) => {
                stop_child(&mut child);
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
        self.child
            .stdin
            .take()
            .ok_or("缺少停止通道")?
            .write_all(&[1])?;
        let end = Instant::now() + Duration::from_secs(15);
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
        if self.measured && value.get("samples").and_then(Value::as_u64) != Some(expected as u64) {
            return Err("結束後的樣本總數與已送出請求不符".into());
        }
        Ok(value)
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        stop_child(&mut self.child);
    }
}

fn read_ready(child: &mut Child) -> Result<SocketAddr> {
    let mut pipe = child.stdout.take().ok_or("缺少啟動通道")?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    let task = std::thread::Builder::new().spawn(move || {
        let mut frame = [0u8; 3];
        let result = pipe.read_exact(&mut frame).map(|_| (frame, pipe));
        let _ = tx.send(result);
    })?;
    let ([marker, high, low], pipe) = rx
        .recv_timeout(Duration::from_secs(5))
        .map_err(|_| "接聽通知逾時")??;
    task.join().map_err(|_| "啟動通道失敗")?;
    let port = u16::from_be_bytes([high, low]);
    if marker != b'R' || port == 0 {
        return Err(io::Error::from(io::ErrorKind::InvalidData).into());
    }
    child.stdout = Some(pipe);
    Ok(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

fn stop_child(child: &mut Child) {
    if !matches!(child.try_wait(), Ok(Some(_))) {
        let _ = child.kill();
        let _ = child.wait();
    }
}
