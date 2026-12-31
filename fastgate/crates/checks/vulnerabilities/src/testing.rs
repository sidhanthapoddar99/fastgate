//! A made-up list, its server on this machine alone, and projects that use it. No test asks the
//! network.

use crate::language::Language;
#[cfg(test)]
use fastgate_store::Home;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;
use zip::write::{SimpleFileOptions, ZipWriter};

/// The records of every list, by language and ID, and what was asked for.
#[derive(Debug, Clone, Default)]
pub struct Osv {
    state: Arc<Mutex<State>>,
    /// Told of every file that is asked for.
    calls: Arc<Condvar>,
    /// Nothing is answered while a test holds this.
    slow: Arc<Mutex<()>>,
}

#[derive(Debug, Default)]
struct State {
    records: BTreeMap<(&'static str, String), Value>,
    /// Answered once in the place of a file: its status and its bytes.
    broken: BTreeMap<String, (u16, Vec<u8>)>,
    /// Files whose next answer ends this many bytes early.
    cut: BTreeMap<String, usize>,
    asked: Vec<String>,
    ranges: bool,
}

/// A record about the versions of one package from 0 on to `fixed`.
pub fn record(id: &str, language: Language, package: &str, fixed: &str, day: u32) -> Value {
    json!({
        "id": id, "modified": format!("2026-01-{day:02}T00:00:00.100Z"),
        "summary": format!("{package} is broken"),
        "database_specific": { "severity": "HIGH" },
        "affected": [{
            "package": { "ecosystem": language.osv(), "name": package },
            "ranges": [{ "type": "SEMVER", "events": [{ "introduced": "0" }, { "fixed": fixed }] }],
        }],
    })
}

impl Osv {
    pub fn new() -> Self {
        let osv = Self::default();
        osv.with(|state| state.ranges = true);
        osv
    }

    fn with<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        change(&mut self.state.lock().expect("no test panicked with it"))
    }

    pub fn put(&self, language: Language, record: Value) {
        let id = record["id"].as_str().expect("an ID").to_owned();
        self.with(|state| state.records.insert((language.osv(), id), record));
    }

    pub fn remove(&self, language: Language, id: &str) {
        self.with(|state| state.records.remove(&(language.osv(), id.to_owned())));
    }

    /// The next answer for `file`.
    pub fn once(&self, file: &str, status: u16, bytes: Vec<u8>) {
        self.with(|state| state.broken.insert(file.to_owned(), (status, bytes)));
    }

    /// The next answer for `file` is `bytes`, broken off before the end the server announced.
    pub fn cut(&self, file: &str, bytes: Vec<u8>) {
        self.with(|state| state.cut.insert(file.to_owned(), 100));
        self.once(file, 200, bytes);
    }

    pub fn without_ranges(&self) {
        self.with(|state| state.ranges = false);
    }

    /// The files asked for since the last look.
    pub fn asked(&self) -> Vec<String> {
        self.with(|state| std::mem::take(&mut state.asked))
    }

    /// Lets every question wait until the guard is gone.
    pub fn hold(&self) -> MutexGuard<'_, ()> {
        self.slow.lock().expect("no test panicked with it")
    }

    /// Waits until somebody asks for a file.
    pub fn wait_until_asked(&self) {
        let state = self.state.lock().expect("no test panicked with it");
        let none = |state: &mut State| state.asked.is_empty();
        let (_state, late) = (self.calls)
            .wait_timeout_while(state, Duration::from_secs(60), none)
            .expect("no test panicked with it");
        assert!(!late.timed_out(), "nobody asked for a list");
    }

    /// The zip of one language, its entries in the order of their names.
    pub fn zip(&self, language: &str) -> Vec<u8> {
        let mut zip = ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let write = |state: &mut State| {
            for ((of, id), record) in &state.records {
                if *of == language {
                    (zip.start_file(format!("{id}.json"), SimpleFileOptions::default()))
                        .expect("an entry");
                    zip.write_all(record.to_string().as_bytes())
                        .expect("written");
                }
            }
        };
        self.with(write);
        zip.finish().expect("a zip").into_inner()
    }

    fn file(&self, path: &str) -> Option<(u16, Vec<u8>)> {
        if let Some(broken) = self.with(|state| state.broken.remove(path)) {
            return Some(broken);
        }
        let (language, file) = path.split_once('/')?;
        let bytes = match file {
            "all.zip" => self.zip(language),
            "modified_id.csv" => self.with(|state| {
                let of = state.records.iter().filter(|((of, _), _)| *of == language);
                let mut lines: Vec<_> = of
                    .map(|((_, id), record)| {
                        // The index leaves the zeros at the end out.
                        let time = record["modified"].as_str().expect("a time");
                        format!("{},{id}\n", time.replace("00Z", "Z"))
                    })
                    .collect();
                lines.sort_by(|a, b| b.cmp(a));
                lines.concat().into_bytes()
            }),
            record => {
                let id = record.strip_suffix(".json")?;
                let all = self.with(|state| state.records.clone());
                let (_, record) = all
                    .iter()
                    .find(|((of, own), _)| *of == language && own == id)?;
                record.to_string().into_bytes()
            }
        };
        Some((200, bytes))
    }

    /// Serves the lists until the test process ends, and gives the address.
    pub fn serve(&self) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let base = format!("http://{}", listener.local_addr().expect("its address"));
        let osv = self.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                drop(osv.answer(&stream));
            }
        });
        base
    }

    fn answer(&self, mut stream: &TcpStream) -> std::io::Result<()> {
        let mut lines = BufReader::new(stream).lines();
        let asked = lines.next().transpose()?.unwrap_or_default();
        let (mut part, mut known) = (None, None);
        while let Some(line) = lines.next().transpose()?.filter(|line| !line.is_empty()) {
            let lower = line.to_lowercase();
            if let Some(range) = lower.strip_prefix("range: bytes=") {
                part = range.split_once('-').map(|(from, to)| {
                    let number = |text: &str| text.parse::<usize>().ok();
                    (number(from), number(to))
                });
            }
            if let Some(etag) = line.strip_prefix("If-None-Match: ") {
                known = Some(etag.to_owned());
            }
        }
        let path = asked
            .split(' ')
            .nth(1)
            .unwrap_or("/")
            .trim_start_matches('/')
            .replace("%20", " ");
        self.with(|state| state.asked.push(path.clone()));
        self.calls.notify_all();
        drop(self.hold());
        let (mut status, mut body) = self.file(&path).unwrap_or((404, Vec::new()));
        let etag = format!(
            "\"{:x}\"",
            body.iter().fold(7_u64, |sum, b| {
                sum.wrapping_mul(31).wrapping_add(u64::from(*b))
            })
        );
        if known.as_ref() == Some(&etag) {
            (status, body) = (304, Vec::new());
        } else if let Some(part) = part.filter(|_| status == 200 && self.with(|s| s.ranges)) {
            let (start, end) = match part {
                (Some(from), Some(to)) => (from, body.len().min(to + 1)),
                (from, to) => (
                    from.unwrap_or_else(|| body.len().saturating_sub(to.unwrap_or(0))),
                    body.len(),
                ),
            };
            (status, body) = (206, body[start..end].to_vec());
        }
        // A cut answer says how long the whole is, and ends before that.
        let long = body.len() + self.with(|state| state.cut.remove(&path)).unwrap_or(0);
        write!(
            stream,
            "HTTP/1.1 {status} x\r\nETag: {etag}\r\nContent-Length: {long}\r\nConnection: close\r\n\r\n"
        )?;
        stream.write_all(&body)
    }
}

/// A home of its own.
#[cfg(test)]
pub(crate) fn home() -> (tempfile::TempDir, Home) {
    let folder = tempfile::tempdir().expect("a folder");
    let home = Home::fixture(folder.path());
    std::fs::create_dir_all(home.path(fastgate_store::Area::Vulnerabilities)).expect("made");
    (folder, home)
}
