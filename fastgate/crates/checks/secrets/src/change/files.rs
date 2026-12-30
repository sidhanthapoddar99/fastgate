//! Untracked regular files as one new-file hunk each.

use super::Change;
use crate::{Report, Secrets, Unknown, clean};
use fastgate_base::fs::regular::{self, Refused};
use fastgate_base::fs::{Beneath, inspect};
use fastgate_workspace::git::Repo;
use std::io::{self, Write};
use std::path::Path;
use std::time::Instant;

const LIMIT: usize = 10 * 1024 * 1024;

pub(super) fn names(repo: &Repo) -> Result<Vec<String>, Unknown> {
    let names = repo.first_new().map_err(|_| Unknown::git())?;
    // The shared listing drops names it cannot turn into text. They must not pass unseen.
    if let Some(listing) = repo.kept_listing()
        && std::str::from_utf8(&listing.untracked).is_err()
    {
        let invalid = listing.untracked.split(|&b| b == 0).any(|name| {
            name.starts_with(repo.prefix.as_bytes()) && std::str::from_utf8(name).is_err()
        });
        if invalid {
            return Err(Unknown::git());
        }
    }
    Ok(names)
}

pub(super) fn untracked(
    change: &Change,
    out: &mut impl Write,
    report: &mut Report,
    rules: &Secrets,
    deadline: Instant,
) -> io::Result<()> {
    let repo = &change.repo;
    if change.new.is_empty() {
        return Ok(());
    }
    let folder = Beneath::open(&repo.top)?;
    for name in &change.new {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let path = format!("{}{name}", repo.prefix);
        let relative = Path::new(&path);
        if fastgate_base::forbidden(relative) {
            continue;
        }
        let Some(file) = open(&folder, &repo.top, relative)? else {
            continue;
        };
        let Some(bytes) = read(file)? else {
            if !rules.excludes(name) {
                report.large.push(clean(name.clone()));
            }
            continue;
        };
        if bytes[..bytes.len().min(8000)].contains(&0) {
            if !rules.excludes(name) {
                report.binary.push(clean(name.clone()));
            }
            continue;
        }
        added(out, &path, &bytes)?;
    }
    Ok(())
}

fn open(folder: &Beneath, top: &Path, path: &Path) -> io::Result<Option<std::fs::File>> {
    match folder.open_regular(path) {
        Ok(file) => Ok(Some(file)),
        Err(e) => match inspect::metadata(top, path)? {
            Some(meta) if meta.is_file() => Err(e),
            _ => Ok(None),
        },
    }
}

fn read(file: std::fs::File) -> io::Result<Option<Vec<u8>>> {
    if file.metadata()?.len() > LIMIT as u64 {
        return Ok(None);
    }
    match regular::read_from(file, LIMIT) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(Refused::TooLong) => Ok(None),
        Err(_) => Err(io::ErrorKind::Other.into()),
    }
}

pub(super) fn added(out: &mut impl Write, path: &str, bytes: &[u8]) -> io::Result<()> {
    let old = quote('a', path);
    let new = quote('b', path);
    writeln!(out, "diff --git {old} {new}")?;
    writeln!(out, "new file mode 100644")?;
    if bytes.is_empty() {
        return Ok(());
    }
    let lines = bytes.split_inclusive(|&b| b == b'\n');
    let count = lines.clone().count();
    writeln!(out, "--- /dev/null\n+++ {new}\n@@ -0,0 +1,{count} @@")?;
    for line in lines {
        out.write_all(b"+")?;
        out.write_all(line)?;
    }
    if !bytes.ends_with(b"\n") {
        out.write_all(b"\n\\ No newline at end of file\n")?;
    }
    Ok(())
}

fn quote(side: char, path: &str) -> String {
    use std::fmt::Write;
    let plain = |b: u8| (b' '..=b'~').contains(&b) && !matches!(b, b'"' | b'\\');
    if path.bytes().all(plain) && !path.contains(' ') {
        return format!("{side}/{path}");
    }
    let mut name = format!("\"{side}/");
    for byte in path.bytes() {
        if plain(byte) {
            name.push(char::from(byte));
        } else {
            write!(name, "\\{byte:03o}").expect("a string takes every byte");
        }
    }
    name.push('"');
    name
}
