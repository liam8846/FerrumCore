use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

pub(super) struct Client {
    socket: BufReader<TcpStream>,
    address: SocketAddr,
    closed: bool,
}

pub(super) struct Reply {
    pub(super) status: u16,
    close: bool,
    body: Vec<u8>,
}

impl Reply {
    pub(super) fn expect_ok(self) -> io::Result<()> {
        if self.status != 200 {
            return Err(io::Error::other(format!(
                "預期成功，實際 HTTP {}",
                self.status
            )));
        }
        Ok(())
    }
}

impl Client {
    pub(super) fn open(address: SocketAddr) -> io::Result<Self> {
        let limit = Duration::from_secs(2);
        let stream = TcpStream::connect_timeout(&address, limit)?;
        stream.set_read_timeout(Some(limit))?;
        stream.set_write_timeout(Some(limit))?;
        stream.set_nodelay(true)?;
        Ok(Self {
            socket: BufReader::new(stream),
            address,
            closed: false,
        })
    }

    fn exchange(&mut self, request: &[u8]) -> io::Result<Reply> {
        if self.closed {
            *self = Self::open(self.address)?;
        }
        self.socket.get_mut().write_all(request)?;
        let reply = read(&mut self.socket)?;
        self.closed = reply.close;
        Ok(reply)
    }

    pub(super) fn pipeline(mut self) -> io::Result<()> {
        let requests = concat!(
            "POST /api/v1/absent HTTP/1.1\r\nHost: localhost\r\nContent-Length: 2\r\n\r\n{}",
            "GET /health/ready HTTP/1.1\r\nHost: localhost\r\n\r\n"
        );
        self.socket.get_mut().write_all(requests.as_bytes())?;
        verify_pair(&mut self.socket)
    }

    pub(super) fn ready(&mut self) -> io::Result<Reply> {
        self.exchange(b"GET /health/ready HTTP/1.1\r\nHost: localhost\r\n\r\n")
    }

    pub(super) fn greet(&mut self) -> io::Result<Reply> {
        const BODY: &str = r#"{"name":"小明"}"#;
        let request = format!(
            "POST /api/v1/greet HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{BODY}",
            BODY.len()
        );
        let response = self.exchange(request.as_bytes())?;
        if response.status == 200 && response.body != r#"{"message":"你好，小明！"}"#.as_bytes()
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(response)
    }
}

fn verify_pair(reader: &mut impl BufRead) -> io::Result<()> {
    let first = read(reader)?;
    let problem: serde_json::Value = serde_json::from_slice(&first.body)?;
    if first.status != 404
        || first.close
        || problem.get("code").and_then(serde_json::Value::as_str) != Some("http.not_found")
    {
        return Err(io::Error::other("第一筆回應應為可重用連線的 404 問題詳情"));
    }
    let second = read(reader)
        .map_err(|err| io::Error::new(err.kind(), format!("第二筆回應未完成　{err}")))?;
    if !second.body.is_empty() {
        return Err(io::ErrorKind::InvalidData.into());
    }
    second.expect_ok()
}

fn read(reader: &mut impl BufRead) -> io::Result<Reply> {
    let mut header = String::new();
    while !header.ends_with("\r\n\r\n") {
        let limit = 16_384usize.saturating_sub(header.len());
        if (&mut *reader).take(limit as u64).read_line(&mut header)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
    let status = header
        .lines()
        .next()
        .and_then(|s| s.strip_prefix("HTTP/1.1 "))
        .and_then(|s| s.split_ascii_whitespace().next())
        .and_then(|s| s.parse().ok())
        .ok_or(io::ErrorKind::InvalidData)?;
    let mut size = None;
    let mut close = false;
    for (key, value) in header.lines().filter_map(|s| s.split_once(':')) {
        if key.eq_ignore_ascii_case("transfer-encoding") {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if key.eq_ignore_ascii_case("connection") {
            close |= value
                .split(',')
                .any(|v| v.trim().eq_ignore_ascii_case("close"));
        }
        if key.eq_ignore_ascii_case("content-length") {
            if size.is_some() {
                return Err(io::ErrorKind::InvalidData.into());
            }
            size = value.trim().parse::<usize>().ok().filter(|n| *n <= 16384);
            if size.is_none() {
                return Err(io::ErrorKind::InvalidData.into());
            }
        }
    }
    let mut body = vec![0u8; size.ok_or(io::ErrorKind::InvalidData)?];
    reader.read_exact(&mut body)?;
    Ok(Reply {
        status,
        body,
        close,
    })
}

#[cfg(test)]
mod tests;
