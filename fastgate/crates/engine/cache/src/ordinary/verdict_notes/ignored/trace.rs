//! A sealed, replaceable index. Store the two ends so a large first folder cannot
//! crowd out the last. Never infer an addition in the unrecorded middle.

use super::{CaseKeys, Changes, Entries};
use crate::maintenance::{self, LockMode};
use crate::ordinary::sealed;
use fastgate_base::fs::regular;
use std::{io, ops::Bound, path::Path};

const LIMIT: usize = 1 << 20;
const PART: usize = 64;
const HEADER: usize = PART + 4 + 1;
const PAYLOAD: usize = LIMIT - sealed::HEAD;

pub(super) fn write(
    path: &Path,
    part: &str,
    files: &Entries,
    hide: impl Fn(&str) -> Option<String>,
) -> io::Result<()> {
    if part.len() != PART {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut bytes = Vec::with_capacity((HEADER + files.len().saturating_mul(96)).min(PAYLOAD));
    bytes.extend_from_slice(part.as_bytes());
    bytes.resize(HEADER, 0);
    let half = HEADER + (PAYLOAD - HEADER) / 2;
    let front = append(&mut bytes, files.iter(), half, &hide);
    let rest = files.len() - front;
    let back = append(&mut bytes, files.iter().rev().take(rest), PAYLOAD, &hide);
    bytes[PART..PART + 4].copy_from_slice(&(front as u32).to_le_bytes());
    // Older indexes may have retained a secret name in plaintext. Never
    // render one of those rows after the original secret has rotated.
    bytes[PART + 4] = 2 + u8::from(back < rest);
    let sealed = sealed::seal(&bytes);
    maintenance::with_ordinary(path, LockMode::Exclusive, |path| {
        let pending = stage(path, &sealed)?;
        std::fs::rename(pending, path)
    })?
}

/// The ordinary lock gives the project one staging file. After a killed
/// writer the next one replaces it, and the trace budget can reclaim it.
pub(super) fn stage(path: &Path, bytes: &[u8]) -> io::Result<std::path::PathBuf> {
    use std::io::Write;
    let pending = path.with_file_name(maintenance::IGNORED_PENDING);
    match std::fs::remove_file(&pending) {
        Ok(()) => (),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    let mut options = std::fs::OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(&pending)?.write_all(bytes)?;
    Ok(pending)
}

fn append<'a>(
    bytes: &mut Vec<u8>,
    rows: impl Iterator<Item = (&'a String, &'a [u8; 32])>,
    limit: usize,
    hide: &impl Fn(&str) -> Option<String>,
) -> usize {
    let mut count = 0;
    for (path, digest) in rows {
        let private = hide(path);
        let path = private.as_deref().unwrap_or(path);
        let Ok(len) = u16::try_from(path.len()) else {
            break;
        };
        if bytes.len() + 2 + path.len() + digest.len() > limit {
            break;
        }
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(path.as_bytes());
        bytes.extend_from_slice(digest);
        count += 1;
    }
    count
}

pub(super) fn compare(
    keys: &CaseKeys,
    path: &Path,
    part: &str,
    now: &Entries,
    changes: &mut Changes,
) -> Option<()> {
    let bytes = regular::read(path, LIMIT).ok()??;
    let mut data = sealed::open(&bytes)?;
    // A concurrent writer can replace the slot independently of the latest note.
    if take::<PART>(&mut data)? != part.as_bytes() {
        return None;
    }
    let front = u32::from_le_bytes(*take(&mut data)?) as usize;
    let partial = match *take(&mut data)? {
        [2] => false,
        [3] => true,
        _ => return None,
    };
    let mut rows = Vec::with_capacity(data.len() / 96);
    while !data.is_empty() {
        let len = u16::from_le_bytes(*take(&mut data)?) as usize;
        let (path, rest) = data.split_at_checked(len)?;
        data = rest;
        rows.push((std::str::from_utf8(path).ok()?, take::<32>(&mut data)?));
    }
    rows.get_mut(front..)?.reverse();
    if !rows
        .iter()
        .map(|(path, _)| path)
        .filter(|p| !p.starts_with('\0'))
        .is_sorted_by(|a, b| a < b)
    {
        return None;
    }
    // Protect even a private row just outside a proven comparison range
    // if the next pass keeps it again.
    changes.hidden.extend(
        rows.iter()
            .filter(|(name, _)| name.starts_with('\0'))
            .map(|(name, _)| name.to_string()),
    );
    changes.partial = partial;
    if !partial {
        changes.compare(keys, &rows, now.iter());
    } else {
        let (head, tail) = rows.split_at(front);
        // A protected name cannot prove the end of a sorted range.
        if let Some(i) = head.iter().rposition(|(name, _)| !name.starts_with('\0')) {
            let head = &head[..=i];
            let end = &head[i].0;
            let range = (Bound::Unbounded, Bound::Included(*end));
            changes.compare(keys, head, now.range::<str, _>(range));
        }
        if let Some(i) = tail.iter().position(|(name, _)| !name.starts_with('\0')) {
            let tail = &tail[i..];
            let start = &tail[0].0;
            let range = (Bound::Included(*start), Bound::Unbounded);
            changes.compare(keys, tail, now.range::<str, _>(range));
        }
    }
    Some(())
}

fn take<'a, const N: usize>(data: &mut &'a [u8]) -> Option<&'a [u8; N]> {
    let (head, rest) = data.split_first_chunk()?;
    *data = rest;
    Some(head)
}
