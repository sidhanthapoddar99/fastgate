//! Releases in a folder, and a server for them on this machine alone. No test asks the network.

use crate::source::{Source, archive};
use sha2::{Digest, Sha256};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;

pub(crate) struct Releases {
    dir: tempfile::TempDir,
}

impl Releases {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().expect("a folder");
        Self { dir }
    }

    pub(crate) fn source(&self) -> Source {
        Source::at(self.dir.path().to_str().expect("a plain path"))
    }

    /// The folder of one release's files.
    pub(crate) fn folder(&self, version: &str) -> PathBuf {
        self.dir.path().join(format!("download/v{version}"))
    }

    /// A release whose program says its version.
    pub(crate) fn add(&self, version: &str) {
        self.add_saying(version, &format!("fastgate {version}"));
    }

    /// A release whose program says `words` to any question.
    pub(crate) fn add_saying(&self, version: &str, words: &str) {
        let folder = self.folder(version);
        std::fs::create_dir_all(&folder).expect("a release");
        let archive = archive().expect("a system with a release");
        pack(
            &folder.join(&archive),
            &format!("#!/bin/sh\necho '{words}'\n"),
        );
        let bytes = std::fs::read(folder.join(&archive)).expect("the archive");
        let sum = fastgate_base::hex::encode(Sha256::digest(bytes));
        self.sums(version, &format!("{sum}  {archive}\n"));
    }

    pub(crate) fn add_without_this_system(&self, version: &str) {
        std::fs::create_dir_all(self.folder(version)).expect("a release");
        self.sums(version, &format!("{}  other.tar.gz\n", "ab".repeat(32)));
    }

    pub(crate) fn sums(&self, version: &str, text: &str) {
        std::fs::write(self.folder(version).join("SHA256SUMS"), text).expect("the sums");
    }

    /// Copies the release's SHA256SUMS to the newest one's place, as GitHub serves it there.
    pub(crate) fn latest(&self, version: &str) {
        let latest = self.dir.path().join("latest/download");
        std::fs::create_dir_all(&latest).expect("the newest");
        let sums = self.folder(version).join("SHA256SUMS");
        std::fs::copy(sums, latest.join("SHA256SUMS")).expect("the sums");
    }

    pub(crate) fn list(&self, versions: &[&str]) {
        let tags = versions.iter().map(|v| format!(r#"{{"tag_name":"v{v}"}}"#));
        let list = format!("[{}]", tags.collect::<Vec<_>>().join(","));
        std::fs::write(self.dir.path().join("list.json"), list).expect("the list");
    }
}

fn pack(archive: &Path, script: &str) {
    let work = tempfile::tempdir().expect("a folder");
    std::fs::write(work.path().join("fastgate"), script).expect("the program");
    let mut tar = Command::new("tar");
    tar.arg("-czf").arg(archive).arg("-C").arg(work.path());
    let done = fastgate_base::launch::output(tar.arg("fastgate")).expect("tar starts");
    assert!(done.status.success(), "tar packs: {done:?}");
}

/// Serves the folder, with `latest` leading to this version's tag. It ends with the test process.
pub(crate) fn serve(releases: &Releases, latest: &str) -> Source {
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let base = format!("http://{}", listener.local_addr().expect("its address"));
    let (root, tag) = (
        releases.dir.path().to_owned(),
        format!("{base}/tag/v{latest}"),
    );
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            drop(answer(&stream, &root, &tag));
        }
    });
    Source::at(&base)
}

fn answer(mut stream: &TcpStream, root: &Path, tag: &str) -> std::io::Result<()> {
    let mut lines = BufReader::new(stream).lines();
    let asked = lines.next().transpose()?.unwrap_or_default();
    while lines.next().transpose()?.is_some_and(|l| !l.is_empty()) {}
    let path = asked.split(' ').nth(1).unwrap_or("/");
    let (head, body) = if path == "/latest" {
        (format!("302 Found\r\nLocation: {tag}"), Vec::new())
    } else {
        match std::fs::read(root.join(path.trim_start_matches('/'))) {
            Ok(bytes) => ("200 OK".to_owned(), bytes),
            Err(_) => ("404 Not Found".to_owned(), b"Not Found".to_vec()),
        }
    };
    let long = body.len();
    write!(
        stream,
        "HTTP/1.1 {head}\r\nContent-Length: {long}\r\nConnection: close\r\n\r\n"
    )?;
    stream.write_all(&body)
}
