//! The index file of one checkout: what stands for each file whose stamps can vouch for it.
//!
//! The file is written whole under another name and renamed, and it begins with the digest of the
//! rest. A file that is cut short, damaged, of another build or of another checkout reads as no
//! index, so every file is hashed again.

use super::Kept;
use super::scan::{Scan, Table};
use super::seen::{Kind, Seen};
use super::stamp::{Stamp, sealed, time};
use fastgate_base::fs::{atomic, regular};
use fastgate_base::hex;
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Raised with every change of the form below.
const FORM: &[u8] = b"fastgate files 1";
const LARGEST: usize = 1 << 30;

/// One index serves one checkout and one list of excluded names.
pub(super) fn path(
    folder: &Path,
    root: &Path,
    exclude: &fastgate_workspace::config::FastIgnore,
) -> PathBuf {
    scoped_path(folder, root, exclude, "")
}

pub(super) fn scoped_path(
    folder: &Path,
    root: &Path,
    exclude: &fastgate_workspace::config::FastIgnore,
    scope: &str,
) -> PathBuf {
    let parts = [
        root.as_os_str().as_encoded_bytes(),
        exclude.digest(),
        scope.as_bytes(),
    ];
    folder.join(format!("files-{}.idx", hex::encode(sealed(&parts))))
}

/// Writes what a pass found, also one that ran out of time: a path it did not reach has no row,
/// unless `kept` has one for it. A row is only a hint that a later look checks against a fresh
/// stat, so a kept row never stands for bytes that changed since it was read.
pub(super) fn write_keeping(
    path: &Path,
    root: &Path,
    scan: &Scan,
    kept: Option<&Table>,
) -> io::Result<()> {
    let mut out = Out(vec![0; 32]);
    out.bytes(FORM);
    out.bytes(root.as_os_str().as_encoded_bytes());
    out.number(time(SystemTime::now()).0.cast_unsigned());
    let had = |at: usize, path: &str| kept.and_then(|kept| kept.seen[kept.near(at, path)?]);
    for (at, (path, row)) in scan.paths.iter().zip(&scan.rows).enumerate() {
        out.bytes(path.as_bytes());
        let seen = match row.as_ref().ok().copied().flatten() {
            Some(seen) => seen.quiet.then_some(seen),
            None => had(at, path),
        };
        out.seen(seen.as_ref());
    }
    let digest = Sha256::digest(&out.0[32..]);
    out.0[..32].copy_from_slice(&digest);
    if let Some(folder) = path.parent() {
        let _ = atomic::create_dir(folder).map_err(io::Error::other)?;
        regular::open_plain_dir(folder)?;
    }
    atomic::write_unflushed(path, &out.0).map_err(io::Error::other)
}

pub(super) fn read(path: &Path, root: &Path) -> Option<Kept> {
    let bytes = regular::read(path, LARGEST).ok()??;
    let (digest, body) = bytes.split_at_checked(32)?;
    if Sha256::digest(body)[..] != *digest {
        return None;
    }
    let mut body = In(body);
    if body.bytes()? != FORM || body.bytes()? != root.as_os_str().as_encoded_bytes() {
        return None;
    }
    // Rounded up to whole seconds, because only an index from before a moment can say what was
    // there at that moment.
    let since = Duration::from_secs(body.number()?.checked_add(1)?);
    let (mut paths, mut seen) = (Vec::new(), Vec::new());
    while !body.0.is_empty() {
        paths.push(String::from_utf8(body.bytes()?.to_vec()).ok()?);
        seen.push(body.seen()?);
    }
    let has_omitted = seen.iter().any(Option::is_none);
    Some(Kept {
        written: UNIX_EPOCH.checked_add(since)?,
        table: Table {
            paths: Arc::new(paths),
            seen: Arc::new(seen),
            refused: Arc::default(),
            has_omitted,
        },
    })
}

pub(super) struct Out(pub(super) Vec<u8>);

/// Every number takes eight bytes.
impl Out {
    pub(super) fn number(&mut self, number: u64) {
        self.0.extend(number.to_le_bytes());
    }

    pub(super) fn bytes(&mut self, bytes: &[u8]) {
        self.number(bytes.len() as u64);
        self.0.extend(bytes);
    }

    /// One byte says whether the row and each of its stamps is there.
    pub(super) fn seen(&mut self, seen: Option<&Seen>) {
        self.seen_with_quiet(seen, false);
    }

    /// Like [`Self::seen`], also keeping the exact `quiet` bit for intra-run handoff.
    pub(super) fn seen_exact(&mut self, seen: Option<&Seen>) {
        self.seen_with_quiet(seen, true);
    }

    fn seen_with_quiet(&mut self, seen: Option<&Seen>, keep_quiet: bool) {
        let Some(seen) = seen else {
            return self.0.push(0);
        };
        let quiet = !keep_quiet || seen.quiet;
        let flags = [
            true,
            seen.executable,
            seen.unopened,
            seen.stamp.is_some(),
            seen.behind.is_some(),
            quiet,
        ];
        let flags = flags
            .into_iter()
            .enumerate()
            .map(|(bit, set)| u8::from(set) << bit);
        self.0.extend([flags.sum(), seen.kind as u8]);
        self.0.extend(seen.digest);
        for stamp in [seen.stamp, seen.behind].into_iter().flatten() {
            stamp
                .numbers()
                .into_iter()
                .for_each(|number| self.number(number));
        }
    }
}

pub(super) struct In<'a>(pub(super) &'a [u8]);

impl<'a> In<'a> {
    pub(super) fn take(&mut self, count: usize) -> Option<&'a [u8]> {
        let (taken, rest) = self.0.split_at_checked(count)?;
        self.0 = rest;
        Some(taken)
    }

    pub(super) fn number(&mut self) -> Option<u64> {
        Some(u64::from_le_bytes(self.take(8)?.try_into().ok()?))
    }

    pub(super) fn bytes(&mut self) -> Option<&'a [u8]> {
        let count = self.number()?.try_into().ok()?;
        self.take(count)
    }

    pub(super) fn stamp(&mut self) -> Option<Stamp> {
        let mut numbers = [0; 8];
        for number in &mut numbers {
            *number = self.number()?;
        }
        Stamp::from_numbers(numbers)
    }

    pub(super) fn seen(&mut self) -> Option<Option<Seen>> {
        self.read_seen(false)
    }

    pub(super) fn seen_exact(&mut self) -> Option<Option<Seen>> {
        self.read_seen(true)
    }

    fn read_seen(&mut self, keep_quiet: bool) -> Option<Option<Seen>> {
        let flags = self.take(1)?[0];
        if flags == 0 {
            return Some(None);
        }
        let set = |bit: u8| flags & (1 << bit) != 0;
        let kind = self.take(1)?[0];
        Some(Some(Seen {
            kind: Kind::ALL.into_iter().find(|known| *known as u8 == kind)?,
            executable: set(1),
            unopened: set(2),
            digest: self.take(32)?.try_into().ok()?,
            stamp: if set(3) { Some(self.stamp()?) } else { None },
            behind: if set(4) { Some(self.stamp()?) } else { None },
            quiet: if keep_quiet { set(5) } else { true },
        }))
    }
}
