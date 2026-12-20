//! Read complete bounded bytes or stream lines to the monitor.

use super::ByteBudget;
use super::{Msg, Pipes, Spawner, Watch};
use fastgate_base::sync::lock;
use std::io::{self, BufRead, BufReader, Read};
use std::sync::{Arc, Mutex, mpsc::Sender};
use std::time::Instant;

pub(super) enum Reading {
    Lines(fn(String) -> Msg),
    Bytes {
        index: usize,
        budget: ByteBudget,
        watch: Option<Watch>,
    },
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
                Reading::Bytes {
                    index,
                    budget,
                    watch,
                } => {
                    let read = match &watch {
                        Some(watch) => read_watched(stream, &budget, &**watch),
                        None => read_bytes(stream, &budget),
                    };
                    let message = match read {
                        Ok(output) => Msg::Captured(index, output),
                        Err(why) => Msg::CaptureFailed(why),
                    };
                    let _ = tx.send(message);
                }
            }
            let at = Instant::now();
            lock(&pipes).close(at);
            let _ = tx.send(Msg::Closed);
        }),
    )
}

fn read_bytes(stream: impl Read, budget: &ByteBudget) -> Result<Vec<u8>, String> {
    read_watched(stream, budget, &|_| {})
}

/// [`read_bytes`], showing `watch` each piece as soon as it is read and kept.
fn read_watched(
    mut stream: impl Read,
    budget: &ByteBudget,
    watch: &dyn Fn(&[u8]),
) -> Result<Vec<u8>, String> {
    let mut chunk = [0; 8192];
    let mut output = Vec::new();
    loop {
        let bytes = match stream.read(&mut chunk) {
            Ok(0) => return Ok(output),
            Err(e) if ended(&e) => return Ok(output),
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("tool output could not be read: {e}")),
        };
        if !budget.charge(bytes) {
            return Err(format!(
                "tool output passed its limit of {}",
                fastgate_base::format::bytes(budget.limit() as u64)
            ));
        }
        // The charge above bounds what is kept. Growth doubles, because an exact reserve
        // reallocates on every chunk, and a heap that cannot grow in place copies it all each time.
        output
            .try_reserve(bytes)
            .map_err(|_| "could not retain bounded tool output")?;
        output.extend_from_slice(&chunk[..bytes]);
        watch(&chunk[..bytes]);
    }
}

/// A pipe whose writers all closed ends some reads with a broken pipe instead of a zero read, as
/// Windows does, so that error is the stream's end, never a fault.
fn ended(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::BrokenPipe
}

fn read_lines(stream: impl Read, tx: &Sender<Msg>, wrap: fn(String) -> Msg) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) => break,
            Err(e) if ended(&e) => break,
            Err(e) => {
                let _ = tx.send(Msg::Unread(format!(
                    "the child's output could not be read: {e}"
                )));
                break;
            }
            Ok(_) => {
                let _ = tx.send(wrap(String::from_utf8_lossy(&buf).into_owned()));
            }
        }
    }
}

// The producers here are `sh` scripts.
#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};
    use std::sync::Barrier;

    #[test]
    fn concurrent_producers_charge_the_same_budget_before_buffering() {
        let budget = ByteBudget::new(10);
        let ready = Barrier::new(2);
        let (a, b) = std::thread::scope(|scope| {
            let run = |source: &'static str| {
                let budget = budget.clone();
                let ready = &ready;
                scope.spawn(move || {
                    let mut producer = Command::new("sh")
                        .args([
                            "-c",
                            "read -r gate && printf '%s' \"$1\"",
                            "fixture",
                            source,
                        ])
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .spawn()
                        .expect("producer");
                    ready.wait();
                    producer
                        .stdin
                        .take()
                        .unwrap()
                        .write_all(b"start\n")
                        .unwrap();
                    let captured = read_bytes(producer.stdout.take().unwrap(), &budget);
                    assert!(producer.wait().unwrap().success());
                    captured
                })
            };
            let first = run("abcdef");
            let second = run("123456");
            (first.join().unwrap(), second.join().unwrap())
        });
        let results = [a, b];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert!(results.iter().flatten().all(|bytes| bytes.len() == 6));
        assert!(
            results
                .iter()
                .filter_map(|r| r.as_ref().err())
                .all(|why| why.contains("passed its limit of 10 B"))
        );
    }

    #[test]
    fn a_capture_keeps_its_whole_budget_across_chunks_and_refuses_one_byte_more() {
        let size = 3 * 8192 + 5;
        let output = || io::repeat(b'x').take(size as u64);
        let kept = read_bytes(output(), &ByteBudget::new(size)).expect("within the budget");
        assert_eq!(kept, vec![b'x'; size]);
        let refused = read_bytes(output(), &ByteBudget::new(size - 1)).unwrap_err();
        assert!(
            refused.contains("passed its limit of 24.0 KiB"),
            "{refused}"
        );
    }
}
