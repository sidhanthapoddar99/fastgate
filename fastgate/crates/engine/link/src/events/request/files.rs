//! The portable link's request: two files in a fresh folder that only this account can enter. In one
//! the worker names itself, and the coordinator takes no name but that of the worker it started. The
//! answer comes in the other. The worker holds that one open from before it asks, so the folder can
//! go as soon as the answer is written.

use super::ANSWER_LIMIT;
use crate::events::{Endpoint, tail_file};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

const REQUEST: &str = "request";
const ANSWER: &str = "answer";
/// The most that is read of a request. A name takes far less.
const REQUEST_LIMIT: u64 = 4096;
/// How often a worker looks for its answer, which mostly waits for the start of a service.
const LOOKS_AGAIN: Duration = Duration::from_millis(5);

pub(super) struct Waits {
    folder: Arc<tempfile::TempDir>,
}

impl Waits {
    pub(super) fn create() -> io::Result<(Waits, Endpoint)> {
        let folder = tail_file::private_folder()?;
        let events = folder.path().join(REQUEST);
        tail_file::create(&events)?;
        tail_file::create(&folder.path().join(ANSWER))?;
        let folder = Arc::new(folder);
        Ok((Waits { folder }, Endpoint::File { events }))
    }

    pub(super) fn verified(&self, worker: (u32, u64)) -> Option<Answer> {
        let mut asked = Vec::new();
        let request = File::open(self.folder.path().join(REQUEST)).ok()?;
        request.take(REQUEST_LIMIT).read_to_end(&mut asked).ok()?;
        let name = name(worker);
        let mut names = asked.split_inclusive(|byte| *byte == b'\n');
        if !names.any(|asks| asks == name.as_bytes()) || !crate::same_process(worker.0, worker.1) {
            return None;
        }
        let file = tail_file::append_to(&self.folder.path().join(ANSWER)).ok()?;
        Some(Answer {
            file,
            sent: false,
            _folder: self.folder.clone(),
        })
    }
}

/// The line by which a worker asks. Its end tells a whole number from the start of a longer one.
fn name((pid, birth): (u32, u64)) -> String {
    format!("{pid} {birth}\n")
}

pub(super) struct Answer {
    file: File,
    sent: bool,
    // Removed with the last end that the coordinator holds, with both files in it.
    _folder: Arc<tempfile::TempDir>,
}

impl Answer {
    pub(super) fn send(mut self, bytes: &[u8]) -> io::Result<()> {
        self.write(bytes)
    }

    /// The size goes first, so the worker can tell a whole answer from a part of it.
    fn write(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.sent = true;
        let mut answer = format!("{}\n", bytes.len()).into_bytes();
        answer.extend_from_slice(bytes);
        self.file.write_all(&answer)
    }
}

impl Drop for Answer {
    /// A worker that gets no answer must not wait for one.
    fn drop(&mut self) {
        if !self.sent {
            let _ = self.write(&[]);
        }
    }
}

pub(super) fn receive(request: &Path, timeout: Duration) -> io::Result<Vec<u8>> {
    let began = Instant::now();
    let mut open = OpenOptions::new();
    open.read(true);
    let mut answer = tail_file::existing(&mut open, &request.with_file_name(ANSWER))?;
    let me = name(crate::this_process()?);
    tail_file::append_to(request)?.write_all(me.as_bytes())?;
    let mut bytes = Vec::new();
    loop {
        (&mut answer).take(ANSWER_LIMIT).read_to_end(&mut bytes)?;
        if let Some(whole) = whole(&bytes)? {
            return Ok(whole.to_vec());
        }
        if began.elapsed() >= timeout {
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(LOOKS_AGAIN);
    }
}

/// The answer behind its size, once all of it is there.
fn whole(bytes: &[u8]) -> io::Result<Option<&[u8]>> {
    let Some(end) = bytes.iter().position(|byte| *byte == b'\n') else {
        return Ok(None);
    };
    let size = std::str::from_utf8(&bytes[..end]).ok();
    let size: Option<usize> = size.and_then(|size| size.parse().ok());
    let size = size.filter(|size| *size as u64 <= ANSWER_LIMIT);
    let size = size.ok_or(io::ErrorKind::InvalidData)?;
    Ok(bytes[end + 1..].get(..size))
}

#[cfg(test)]
mod tests {
    use super::whole;

    #[test]
    fn an_answer_counts_once_all_of_it_is_there() {
        for part in ["", "1", "12", "12\n", "12\nfirst\nsecon"] {
            assert_eq!(whole(part.as_bytes()).unwrap(), None, "{part:?}");
        }
        let all = whole(b"12\nfirst\nsecond").unwrap();
        assert_eq!(all, Some(&b"first\nsecond"[..]));
        assert_eq!(whole(b"0\n").unwrap(), Some(&b""[..]));
        assert!(whole(b"many\nbytes").is_err());
        assert!(whole(b"1048577\n").is_err(), "more than an answer holds");
    }
}
