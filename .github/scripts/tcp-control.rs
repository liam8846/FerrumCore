//! 回送診斷只傳送固定測試資料，交叉比較讀取模式、位址族及協定辨識對首筆資料的影響。
#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, TcpListener, TcpStream};
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(3);
const SETTINGS: &[u8;39] = b"\0\0\x1e\x04\0\0\0\0\0\0\x01\0\0\x10\0\0\x03\0\0\0\x08\0\x04\0\0\x40\0\0\x05\0\0\x40\0\0\x06\0\0\x40\0";
const PREFACE: &[u8; 33] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\0\0\0\x04\0\0\0\0\0";

fn receive(stream: &mut TcpStream, mut remaining: &mut [u8], end: Instant) -> io::Result<()> {
    while !remaining.is_empty() {
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match stream.read(remaining) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(count) => {
                remaining = remaining
                    .get_mut(count..)
                    .ok_or(io::ErrorKind::InvalidData)?
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => std::thread::yield_now(),
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn through_eof(stream: &mut TcpStream, end: Instant, contents: &mut Vec<u8>) -> io::Result<()> {
    let mut buffer = [0; 512];
    while contents.len() <= 4096 {
        let remaining = end
            .checked_duration_since(Instant::now())
            .ok_or(io::ErrorKind::TimedOut)?;
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(remaining))?;
        match stream.read(&mut buffer) {
            Ok(0) => return Ok(()),
            Ok(size) => {
                contents.extend_from_slice(buffer.get(..size).ok_or(io::ErrorKind::InvalidData)?)
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => std::thread::yield_now(),
            Err(error) => return Err(error),
        }
    }
    Err(io::ErrorKind::InvalidData.into())
}

fn hex(bytes: &[u8]) -> Result<String, io::Error> {
    use std::fmt::Write;
    let mut result = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        write!(result, "{byte:02x}").map_err(io::Error::other)?;
    }
    Ok(result)
}

fn send(stream: &mut TcpStream, mut remaining: &[u8]) -> io::Result<()> {
    let end = Instant::now() + LIMIT;
    while !remaining.is_empty() {
        if Instant::now() >= end {
            return Err(io::ErrorKind::TimedOut.into());
        }
        match stream.write(remaining) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(count) => remaining = remaining.get(count..).ok_or(io::ErrorKind::InvalidData)?,
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => std::thread::yield_now(),
            Err(err) => return Err(err),
        }
    }
    Ok(())
}

fn probe(ip: IpAddr, h2: bool, nonblocking: bool, round: usize) -> io::Result<bool> {
    let listener = TcpListener::bind((ip, 0))?;
    let mut client = TcpStream::connect_timeout(&listener.local_addr()?, LIMIT)?;
    let (mut server, _) = listener.accept()?;
    for socket in [&client, &server] {
        socket.set_nodelay(true)?;
        socket.set_read_timeout(Some(LIMIT))?;
        socket.set_write_timeout(Some(LIMIT))?;
    }
    let expected = if h2 { SETTINGS } else { &[65; 39] };
    let mut received = [0; 39];
    client.set_nonblocking(nonblocking)?;
    let start = Instant::now();
    let input = if h2 { PREFACE } else { &[65; 33] };
    send(&mut client, input)?;
    let sent = start.elapsed();
    server.write_all(expected)?;
    let end = start + LIMIT;
    receive(&mut client, &mut received, end)?;
    let elapsed = start.elapsed();
    let mut response = received.to_vec();
    let mut request = Vec::new();
    let finished = (|| -> io::Result<()> {
        client.shutdown(Shutdown::Write)?;
        server.shutdown(Shutdown::Write)?;
        through_eof(&mut client, end, &mut response)?;
        through_eof(&mut server, end, &mut request)
    })();
    let eof = finished.is_ok();
    let same = eof && response == *expected && request == *input;
    let window = received
        .get(23..27)
        .and_then(|b| <[u8; 4]>::try_from(b).ok())
        .map(u32::from_be_bytes)
        .ok_or(io::ErrorKind::InvalidData)?;
    writeln!(
        io::stdout().lock(),
        "{round},{ip},{h2},{nonblocking},{},{},{window},{same},{eof},{},{}",
        sent.as_micros(),
        elapsed.as_micros(),
        hex(&response)?,
        hex(&request)?
    )?;
    if let Err(error) = finished {
        writeln!(
            io::stderr().lock(),
            "回送未完整結束 {round} {ip} {h2} {nonblocking} {:?}",
            error.kind()
        )?;
    }
    Ok(same)
}

fn main() -> io::Result<()> {
    writeln!(
        io::stdout().lock(),
        "round,ip,h2,nonblocking,write_us,receive_us,field,identical,eof,response_hex,request_hex"
    )?;
    let mut passed = true;
    for round in 0..8 {
        for ip in [
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V6(Ipv6Addr::LOCALHOST),
        ] {
            for offset in 0..4 {
                let mode = (round + offset) % 4;
                passed &= probe(ip, mode >= 2, mode % 2 == 1, round)?;
            }
        }
    }
    if !passed {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(())
}
