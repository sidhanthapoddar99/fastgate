//! A sealed, replaceable index. Store the two ends so a large first folder cannot
//! crowd out the last. Never infer an addition in the unrecorded middle.

use super::{Changes, Entries};
use crate::ordinary::{sealed, write_ordinary};
use fastgate_base::fs::regular;
use std::{io, ops::Bound, path::Path};

const LIMIT: usize = 1 << 20;
const PART: usize = 64;
const HEADER: usize = PART + 4 + 1;
const PAYLOAD: usize = LIMIT - sealed::HEAD;

pub(super) fn write(path: &Path, part: &str, files: &Entries) -> io::Result<()> {
    if part.len() != PART {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut bytes = Vec::with_capacity((HEADER + files.len().saturating_mul(96)).min(PAYLOAD));
    bytes.extend_from_slice(part.as_bytes());
    bytes.resize(HEADER, 0);
    let half = HEADER + (PAYLOAD - HEADER) / 2;
    let front = append(&mut bytes, files.iter(), half);
    let rest = files.len() - front;
    let back = append(&mut bytes, files.iter().rev().take(rest), PAYLOAD);
    bytes[PART..PART + 4].copy_from_slice(&(front as u32).to_le_bytes());
    bytes[PART + 4] = u8::from(back < rest);
    write_ordinary(path, &bytes)
}

fn append<'a>(
    bytes: &mut Vec<u8>,
    rows: impl Iterator<Item = (&'a String, &'a [u8; 32])>,
    limit: usize,
) -> usize {
    let mut count = 0;
    for (path, digest) in rows {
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

pub(super) fn compare(path: &Path, part: &str, now: &Entries, changes: &mut Changes) -> Option<()> {
    let bytes = regular::read(path, LIMIT).ok()??;
    let mut data = sealed::open(&bytes)?;
    // A concurrent writer can replace the slot independently of the latest note.
    if take::<PART>(&mut data)? != part.as_bytes() {
        return None;
    }
    let front = u32::from_le_bytes(*take(&mut data)?) as usize;
    let partial = match *take(&mut data)? {
        [0] => false,
        [1] => true,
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
    if !rows.windows(2).all(|pair| pair[0].0 < pair[1].0) {
        return None;
    }
    changes.partial = partial;
    if !partial {
        changes.compare(&rows, now.iter());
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
    }
    Some(())
}

fn take<'a, const N: usize>(data: &mut &'a [u8]) -> Option<&'a [u8; N]> {
    let (head, rest) = data.split_first_chunk()?;
    *data = rest;
    Some(head)
}
