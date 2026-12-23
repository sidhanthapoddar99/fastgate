//! A sealed, replaceable index. Only public rows reach the encoder.
use super::{Baseline, Changes, Entries, protected};
use crate::maintenance::{self, LockMode};
use crate::ordinary::sealed;
use fastgate_base::fs::{flock, regular};
use std::{io, ops::Bound, path::Path};

const LIMIT: usize = 1 << 20;
const PART: usize = 64;
const HEADER: usize = PART + 4 + 1;
const PAYLOAD: usize = LIMIT - sealed::HEAD;

/// The project has one staging file. Pruning takes the ordinary lock
/// exclusively, and pass lookups can share it throughout a trace write.
/// A write waits for whoever holds that lock alone, but never for another
/// trace: that one loses only the names of what changed.
pub(super) fn with_writer<T>(
    path: &Path,
    write: impl FnOnce(&Path) -> io::Result<T>,
) -> io::Result<T> {
    maintenance::with_ordinary(path, LockMode::Shared, |path| {
        let file = flock::open_lock_file_nonblocking(&path.with_file_name(".ignored.lock"))?;
        let _writer = flock::FileLock::try_exclusive(file).map_err(io::Error::from)?;
        write(path)
    })?
}

pub(super) fn write(
    path: &Path,
    part: &str,
    files: &Entries,
    hide: impl Fn(&str) -> bool,
) -> io::Result<()> {
    if part.len() != PART {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut bytes = Vec::with_capacity((HEADER + files.len().saturating_mul(96)).min(PAYLOAD));
    bytes.extend_from_slice(part.as_bytes());
    bytes.resize(HEADER, 0);
    let mut omitted = false;
    let mut keep = |name: &str| {
        // Fixed credential paths can be recognised again. A rotated
        // secret cannot, so only those omissions make pairings uncertain.
        if protected(name) {
            return false;
        }
        let skip = hide(name);
        omitted |= skip;
        !skip
    };
    let half = HEADER + (PAYLOAD - HEADER) / 2;
    let (seen, front) = append(&mut bytes, files.iter(), half, &mut keep);
    let rest = files.len() - seen;
    let (back, _) = append(
        &mut bytes,
        files.iter().rev().take(rest),
        PAYLOAD,
        &mut keep,
    );
    bytes[PART..PART + 4].copy_from_slice(&(front as u32).to_le_bytes());
    bytes[PART + 4] = 8 | u8::from(back < rest) | (u8::from(omitted) << 1);
    let sealed = sealed::seal(&bytes);
    with_writer(path, |path| {
        let pending = stage(path, &sealed)?;
        std::fs::rename(pending, path)
    })
}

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
    keep: &mut impl FnMut(&str) -> bool,
) -> (usize, usize) {
    let (mut seen, mut public) = (0, 0);
    let mut budget = limit - bytes.len();
    for (name, digest) in rows {
        let Ok(len) = u16::try_from(name.len()) else {
            break;
        };
        let Some(left) = budget.checked_sub(2 + name.len() + digest.len()) else {
            break;
        };
        budget = left;
        seen += 1;
        if !keep(name) {
            continue;
        }
        bytes.extend_from_slice(&len.to_le_bytes());
        bytes.extend_from_slice(name.as_bytes());
        bytes.extend_from_slice(digest);
        public += 1;
    }
    (seen, public)
}

pub(super) fn compare(
    path: &Path,
    old: &Baseline,
    now: &Entries,
    changes: &mut Changes,
) -> Option<()> {
    let bytes = regular::read(path, LIMIT).ok()??;
    let mut data = sealed::open(&bytes)?;
    if take::<PART>(&mut data)? != old.part.as_bytes() {
        return None;
    }
    let front = u32::from_le_bytes(*take(&mut data)?) as usize;
    let [flags] = *take(&mut data)?;
    if flags & !3 != 8 {
        return None;
    }
    let mut rows = Vec::with_capacity(data.len() / 96);
    while !data.is_empty() {
        let len = u16::from_le_bytes(*take(&mut data)?) as usize;
        let (path, rest) = data.split_at_checked(len)?;
        data = rest;
        rows.push((std::str::from_utf8(path).ok()?, take::<32>(&mut data)?));
    }
    rows.get_mut(front..)?.reverse();
    if rows.len() > old.count || !rows.windows(2).all(|pair| pair[0].0 < pair[1].0) {
        return None;
    }
    changes.partial = flags & 1 != 0;
    if flags & 2 != 0 {
        changes.with_omissions(&rows, now, old.count);
    } else if !changes.partial {
        changes.compare(&rows, now.iter());
        if old.count > rows.len() {
            let unpaired = std::mem::take(&mut changes.protected);
            changes.count_unpaired(old.count - rows.len(), unpaired);
        }
    } else {
        let (head, tail) = rows.split_at(front);
        if let Some((end, _)) = head.last() {
            let range = (Bound::Unbounded, Bound::Included(*end));
            changes.compare(head, now.range::<str, _>(range));
        }
        if let Some((start, _)) = tail.first() {
            let range = (Bound::Included(*start), Bound::Unbounded);
            changes.compare(tail, now.range::<str, _>(range));
        }
        changes.protected = 0;
    }
    Some(())
}

fn take<'a, const N: usize>(data: &mut &'a [u8]) -> Option<&'a [u8; N]> {
    let (head, rest) = data.split_first_chunk()?;
    *data = rest;
    Some(head)
}
