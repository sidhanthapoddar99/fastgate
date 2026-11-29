//! Read complete bounded bytes or stream lines to the monitor.

use super::{Msg, Pipes, Spawner};
use std::io::{self, BufRead, BufReader, Read};
use std::sync::{Arc, Mutex, mpsc::Sender};
use std::time::Instant;

pub(super) enum Reading {
    Lines(fn(String) -> Msg),
    Bytes { index: usize, bytes: usize },
}

pub(super) fn reader(
    stream: impl Read + Send + 'static,
    tx: Sender<Msg>,
    mode: Reading,
    pipes: Arc<Mutex<Pipes>>,
    spawn: &mut Spawner<'_>,
    name: &str,
) -> io::Result<()> {
    spawn(
        name,
        Box::new(move || {
            match mode {
                Reading::Lines(wrap) => read_lines(stream, &tx, wrap),
                Reading::Bytes { index, bytes } => {
                    let mut output = Vec::new();
                    let message = match stream.take(bytes as u64 + 1).read_to_end(&mut output) {
                        Ok(_) if output.len() <= bytes => Msg::Captured(index, output),
                        Ok(_) => Msg::CaptureFailed("tool output exceeded its byte limit".into()),
                        Err(error) => {
                            Msg::CaptureFailed(format!("tool output could not be read: {error}"))
                        }
                    };
                    let _ = tx.send(message);
                }
            }
            let at = Instant::now();
            crate::process::lock(&pipes).close(at);
            let _ = tx.send(Msg::Closed);
        }),
    )
}

fn read_lines(stream: impl Read, tx: &Sender<Msg>, wrap: fn(String) -> Msg) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Err(e) => {
                let _ = tx.send(Msg::Unread(format!(
                    "the child's output could not be read: {e}"
                )));
                break;
            }
            Ok(_) => {
                while buf.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                    buf.pop();
                }
                let _ = tx.send(wrap(String::from_utf8_lossy(&buf).into_owned()));
            }
        }
    }
}
