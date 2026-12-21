//! Wait on a Docker exit event between bounded connection attempts. An HTTP
//! probe reads only the first status line and never follows redirects.
use crate::cleanup::Engine;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub(super) fn wait(
    engine: &Engine,
    id: &str,
    port: u16,
    http: Option<&str>,
    until: Instant,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), String> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let probe = || attempt(address, http, until).unwrap_or(false);
    if !cancelled() && probe() {
        return Ok(());
    }
    let mut command = Command::new(&engine.client);
    command
        .args(["--host", &engine.host, "wait", id])
        .env_remove("DOCKER_HOST")
        .env_remove("DOCKER_CONTEXT")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child =
        fastgate_base::launch::spawn(&mut command).map_err(|_| "cannot watch the resource")?;
    let mut delay = Duration::from_millis(5);
    let result = loop {
        if cancelled() {
            break Err("resource cancelled before readiness".into());
        }
        if Instant::now() >= until {
            break Err("resource readiness timed out".into());
        }
        let next = (Instant::now() + delay).min(until);
        match fastgate_base::launch::wait_until(&mut child, next) {
            Ok(None) => {}
            _ => break Err("resource stopped before readiness could be verified".into()),
        }
        if probe() {
            break Ok(());
        }
        delay = (delay * 2).min(Duration::from_millis(250));
    };
    let _ = child.kill();
    let _ = child.wait();
    result
}

fn attempt(address: SocketAddr, http: Option<&str>, until: Instant) -> std::io::Result<bool> {
    let left = || {
        until
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(250))
    };
    if left().is_zero() {
        return Ok(false);
    }
    let mut stream = TcpStream::connect_timeout(&address, left())?;
    let Some(path) = http else {
        return Ok(true);
    };
    stream.set_write_timeout(Some(left()))?;
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    )?;
    let mut line = String::new();
    let mut reader = BufReader::new(stream);
    while line.len() < 1024 && Instant::now() < until {
        reader.get_ref().set_read_timeout(Some(left()))?;
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            break;
        }
        let n = buf.len().min(1024 - line.len());
        let end = buf[..n].iter().position(|b| *b == b'\n');
        let count = end.map_or(n, |i| i + 1);
        line.push_str(std::str::from_utf8(&buf[..count]).unwrap_or_default());
        reader.consume(count);
        if end.is_some() {
            return Ok(successful(&line));
        }
    }
    Ok(false)
}

pub(crate) fn successful(line: &str) -> bool {
    let mut fields = line.split_ascii_whitespace();
    matches!(fields.next(), Some("HTTP/1.1" | "HTTP/1.0"))
        && fields.next().is_some_and(|code| {
            code.len() == 3 && code.starts_with('2') && code.bytes().all(|b| b.is_ascii_digit())
        })
}
