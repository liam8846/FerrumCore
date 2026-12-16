use super::*;

#[test]
fn ordered_pair_requires_a_complete_second_message() -> io::Result<()> {
    let body = r#"{"code":"http.not_found"}"#;
    let first = format!(
        "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    assert!(verify_pair(&mut first.as_bytes()).is_err());
    let pair = format!("{first}HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n");
    verify_pair(&mut pair.as_bytes())?;
    assert!(verify_pair(&mut pair.replace("200 OK", "503 Unavailable").as_bytes()).is_err());
    assert!(verify_pair(&mut pair.replace("404 Not Found", "200 OK").as_bytes()).is_err());
    Ok(())
}

#[test]
fn only_complete_unambiguous_messages_contribute_samples() -> io::Result<()> {
    for raw in [
        "HTTP/1.1 200 OK\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nContent-Length: 0\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nTransfer-Encoding: chunked\r\n\r\n",
        "HTTP/1.1 200 OK\r\nContent-Length: 16385\r\n\r\n",
    ] {
        assert!(read(&mut raw.as_bytes()).is_err());
    }
    let mut pair=b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\naHTTP/1.1 429 Busy\r\nContent-Length: 0\r\n\r\n".as_slice();
    read(&mut pair)?.expect_ok()?;
    assert_eq!(read(&mut pair)?.status, 429);
    assert!(pair.is_empty());
    let mut last =
        b"HTTP/1.1 429 Busy\r\nContent-Length: 0\r\nConnection: CLOSE\r\n\r\n".as_slice();
    assert!(read(&mut last)?.close);
    Ok(())
}
