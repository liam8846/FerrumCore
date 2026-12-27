//! 以相同的本機回送端比較兩種客戶端，保留每條連線的首次與再次往返。

use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

const LIMIT: Duration = Duration::from_secs(2);
const PAYLOAD: [u8; 40] = [65; 40];

pub(super) fn compare(directory: &Path) -> io::Result<()> {
    let mut output = std::fs::File::create_new(directory.join("echo.csv"))?;
    writeln!(
        output,
        "connection,nonblocking,turn,connect_us,write_us,first_byte_us,roundtrip_us"
    )?;
    for index in 0..16 {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let address = listener.local_addr()?;
        let socket = connect(address)?;
        let (mut server, _) = listener.accept()?;
        configure(&server)?;
        std::thread::scope(|scope| {
            let worker = scope.spawn(move || serve(&mut server));
            let client = exchange(socket, index, &mut output);
            worker
                .join()
                .map_err(|_| io::Error::other("回送工作中止"))??;
            client
        })?;
    }
    Ok(())
}

fn configure(socket: &TcpStream) -> io::Result<()> {
    socket.set_read_timeout(Some(LIMIT))?;
    socket.set_write_timeout(Some(LIMIT))?;
    socket.set_nodelay(true)
}

fn connect(address: SocketAddr) -> io::Result<(TcpStream, Duration)> {
    let start = Instant::now();
    let socket = TcpStream::connect_timeout(&address, LIMIT)?;
    let elapsed = start.elapsed();
    configure(&socket)?;
    Ok((socket, elapsed))
}

fn serve(socket: &mut TcpStream) -> io::Result<()> {
    for _ in 0..2 {
        let mut bytes = [0; 40];
        socket.read_exact(&mut bytes)?;
        if bytes != PAYLOAD {
            return Err(io::ErrorKind::InvalidData.into());
        }
        socket.write_all(&bytes)?;
    }
    Ok(())
}

fn exchange(
    (mut socket, connected): (TcpStream, Duration),
    index: usize,
    output: &mut impl Write,
) -> io::Result<()> {
    let mode = matches!(index % 4, 1 | 2);
    socket.set_nonblocking(mode)?;
    for turn in 1..=2 {
        let start = Instant::now();
        let end = start + LIMIT;
        let mut remaining = PAYLOAD.as_slice();
        while !remaining.is_empty() {
            let size = progress(end, || socket.write(remaining))?;
            remaining = remaining.get(size..).ok_or(io::ErrorKind::InvalidData)?;
        }
        let sent = start.elapsed();
        let mut reply = [0; 40];
        let (first, mut rest) = reply.split_first_mut().ok_or(io::ErrorKind::InvalidData)?;
        progress(end, || socket.read(std::slice::from_mut(first)))?;
        let received = start.elapsed();
        while !rest.is_empty() {
            let size = progress(end, || socket.read(rest))?;
            rest = rest.get_mut(size..).ok_or(io::ErrorKind::InvalidData)?;
        }
        let elapsed = start.elapsed();
        if reply != PAYLOAD {
            return Err(io::ErrorKind::InvalidData.into());
        }
        writeln!(
            output,
            "{index},{mode},{turn},{},{},{},{}",
            connected.as_micros(),
            sent.as_micros(),
            received.as_micros(),
            elapsed.as_micros()
        )?;
    }
    Ok(())
}

fn progress(end: Instant, mut operation: impl FnMut() -> io::Result<usize>) -> io::Result<usize> {
    while Instant::now() < end {
        match operation() {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => std::thread::yield_now(),
            result => return result,
        }
    }
    Err(io::ErrorKind::TimedOut.into())
}
