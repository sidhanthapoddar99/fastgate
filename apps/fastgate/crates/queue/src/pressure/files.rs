//! The recorder's disposable files. Only the elected writer opens them for writing.

use super::{Sample, Trace};
use fastgate_store::regular;
use rustix::fs::{Mode, OFlags};
use std::fs::{self, File};
use std::io::{self, Seek, SeekFrom, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

pub(super) const ARCHIVE_BYTES: usize = 1 << 20;
pub(super) const COMPACT_ROW_BYTES: usize = 8 << 10;
pub(super) const OVERVIEW_BYTES: usize = 16 << 20;
pub(super) const EPISODE_BYTES: usize = 2 << 20;
pub(super) const MAX_ROW: usize = 64 << 10;
pub(super) const SIGNAL_BYTES: usize = 1024;

pub(super) fn writable(path: &Path, append: bool) -> io::Result<File> {
    let mut flags = OFlags::RDWR | OFlags::CREATE | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    if append {
        flags |= OFlags::APPEND;
    }
    let file = File::from(rustix::fs::open(
        path,
        flags | OFlags::CLOEXEC,
        Mode::RUSR | Mode::WUSR,
    )?);
    let meta = file.metadata()?;
    let uid = rustix::process::geteuid().as_raw();
    if !meta.is_file() || meta.uid() != uid || meta.nlink() != 1 || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "pressure recorder needs a private regular file with one link",
        ));
    }
    Ok(file)
}

/// These observations can be lost on a crash. Their readers need atomic visibility, not fsync.
pub(super) fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let next = path.with_extension("next");
    let mut file = writable(&next, false)?;
    file.set_len(0)?;
    file.write_all(bytes)?;
    fs::rename(&next, path)
}

pub(super) fn append(path: &Path, row: &Sample, limit: usize) -> io::Result<()> {
    let mut bytes = serde_json::to_vec(row)?;
    if matches!(limit, ARCHIVE_BYTES | OVERVIEW_BYTES) && bytes.len() >= COMPACT_ROW_BYTES {
        bytes = serde_json::to_vec(&row.compact())?;
    }
    bytes.push(b'\n');
    if bytes.len() > MAX_ROW {
        return Err(io::Error::other("pressure sample exceeds its size limit"));
    }
    let mut file = writable(path, true)?;
    let len = file.seek(SeekFrom::End(0))?;
    if len + bytes.len() as u64 > limit as u64 {
        return compact(path, file, &bytes, limit / 2);
    }
    trim_partial(&mut file, len)?;
    file.write_all(&bytes)
}

fn trim_partial(file: &mut File, end: u64) -> io::Result<()> {
    use std::io::Read;
    if end == 0 {
        return Ok(());
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0; 1];
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(());
    }
    let len = end.min(MAX_ROW as u64);
    file.seek(SeekFrom::Start(end - len))?;
    let tail = regular::read_from(&mut *file, MAX_ROW).map_err(read_error)?;
    let complete = tail.iter().rposition(|b| *b == b'\n');
    match complete {
        Some(at) => file.set_len(end - len + at as u64 + 1),
        None if len == end => file.set_len(0),
        None => Err(io::Error::other(
            "pressure trace contains an oversized partial row",
        )),
    }
}

fn compact(path: &Path, mut file: File, bytes: &[u8], window: usize) -> io::Result<()> {
    let len = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(len.saturating_sub(window as u64)))?;
    let tail = regular::read_from(file, window).map_err(read_error)?;
    let mut kept = Vec::with_capacity(tail.len() + bytes.len());
    let complete = complete_prefix(&tail);
    if let Some(first) = complete.iter().position(|byte| *byte == b'\n') {
        kept.extend_from_slice(&complete[first + 1..]);
    }
    kept.extend_from_slice(bytes);
    replace(path, &kept)
}

fn complete_prefix(bytes: &[u8]) -> &[u8] {
    let len = bytes.iter().rposition(|b| *b == b'\n').map_or(0, |i| i + 1);
    &bytes[..len]
}

pub(super) fn history(path: &Path, limit: usize) -> io::Result<Option<Trace>> {
    let Some(bytes) = regular::read(path, limit).map_err(read_error)? else {
        return Ok(None);
    };
    let complete = complete_prefix(&bytes);
    let mut samples = Vec::new();
    let mut skipped_rows = 0;
    for row in complete.split_inclusive(|byte| *byte == b'\n') {
        match serde_json::from_slice(row) {
            Ok(sample) => samples.push(sample),
            Err(_) => skipped_rows += 1,
        }
    }
    Ok(Some(Trace {
        samples,
        incomplete_tail: complete.len() != bytes.len(),
        skipped_rows,
        ..Trace::default()
    }))
}

pub(super) fn read_error(error: regular::Refused) -> io::Error {
    match error {
        regular::Refused::NotRegular(kind) => {
            io::Error::other(format!("expected a regular file, got {kind}"))
        }
        regular::Refused::TooLong => {
            io::Error::other("file exceeds the pressure recorder's read limit")
        }
        regular::Refused::Failed(error) => error,
    }
}

#[cfg(test)]
mod tests;
