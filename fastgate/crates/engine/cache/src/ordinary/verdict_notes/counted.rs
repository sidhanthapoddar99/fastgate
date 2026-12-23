//! What the last pass of each target in a checkout counts that Git does not list, so a selection by
//! Git's changes still finds an edit to it. It holds every such file in the checkout, as the key
//! counts it. A new compiler or another variable is no file there: a run with no change set sees
//! those by the key.
//!
//! Each target has a file of its own, written with every pass that is stored or reused, also when
//! the pass counts nothing of the kind. No file says that the target never passed here. A file that
//! cannot be read, or that holds no list, says that nobody knows what the pass counts. So a
//! selection looks the target up, and the pass found by its key gives it a whole record again.

use crate::files::ignored::Counted;
use crate::ordinary::{MAX_ENTRY, Results, Stored, VerdictKey, checkout_id, read, sealed};
use fastgate_base::fs::{flock, regular};
use fastgate_base::hex;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// The records of fastgate 0.6, one file for all targets of a checkout.
const OLDER: &str = "ignored inputs of the passes v2";

/// The pass's name comes first, so that a look for it reads no further.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pass: String,
    /// `None` when nobody knows what the pass counts, or when the list is too long to keep.
    counted: Option<Counted>,
}

impl Record {
    pub fn counted(&self) -> Option<&Counted> {
        self.counted.as_ref()
    }
}

impl VerdictKey {
    /// The name of the pass that the run `origin` stored under this key.
    pub fn pass(&self, origin: &str) -> String {
        let key = hex::encode(Sha256::digest(self.selector.as_bytes()));
        format!("{key} {origin}")
    }
}

impl Results {
    /// The record of `target`. Unreadable too when a version of fastgate that keeps no record gave
    /// the target its last pass here, because that pass can count other files.
    pub fn counted(&self, root: &Path, target: &str) -> Stored<Record> {
        let path = self.counted_path(root, target);
        let found = read(&path);
        let written = |path: &Path| path.symlink_metadata().and_then(|meta| meta.modified());
        let older = match &found {
            Stored::Nothing => self.passed(root, target),
            // Such a version writes this file for all targets, with a pass that counts other files.
            Stored::Kept(_) => written(&self.memo_path(root, OLDER))
                .is_ok_and(|other| written(&path).is_ok_and(|own| own < other)),
            Stored::Unreadable => false,
        };
        if older { Stored::Unreadable } else { found }
    }

    /// Whether the record of `target` is that of `pass`.
    pub fn counts_for(&self, root: &Path, target: &str, pass: &str) -> bool {
        let start = serde_json::to_string(pass).map(|pass| format!("{{\"pass\":{pass},"));
        let (Ok(start), Ok(Some(file))) = (start, regular::open(&self.counted_path(root, target)))
        else {
            return false;
        };
        let mut head = Vec::new();
        let read = file.take((sealed::HEAD + start.len()) as u64);
        { read }.read_to_end(&mut head).is_ok()
            && head.get(sealed::HEAD..) == Some(start.as_bytes())
    }

    /// Makes `counted` the record of `target`, then has `publish` store `pass`, which counts it. In
    /// that order, and one run at a time, a run that ends halfway leaves the list of files the
    /// target passed with, and no pass that counts more than its record says. `None` for a pass of
    /// which nobody knows what it counts. A record that cannot be written stores no pass.
    pub fn keep_counted<T>(
        &self,
        (root, target): (&Path, &str),
        (pass, counted): (&str, Option<Counted>),
        publish: impl FnOnce() -> T,
    ) -> io::Result<T> {
        let _turn = self.turn(root)?;
        write(&self.counted_path(root, target), pass, counted)?;
        Ok(publish())
    }

    /// Replaces `was`, a record that a selection read, with `counted`: the same files at the
    /// revisions of now, or `None` when `was` could not be read. A record that a run wrote since
    /// then stays.
    pub fn refresh_counted(
        &self,
        (root, target): (&Path, &str),
        was: Option<&Record>,
        counted: Option<Counted>,
    ) {
        let pass = was.map_or("", |was| was.pass.as_str());
        let stays = || !pass.is_empty() && !self.counts_for(root, target, pass);
        // The old record is still true: it only has the next look read the same files again.
        if let Ok(_turn) = self.turn(root)
            && !stays()
        {
            let _ = write(&self.counted_path(root, target), pass, counted);
        }
    }

    fn turn(&self, root: &Path) -> io::Result<flock::FileLock> {
        let name = format!("counted-{}.lock", checkout(root));
        flock::FileLock::exclusive(flock::open_lock_file(&self.folder.join(name))?)
    }

    fn counted_path(&self, root: &Path, target: &str) -> PathBuf {
        let target = hex::encode(Sha256::digest(target.as_bytes()));
        self.folder
            .join(format!("counted-{}-{target}.json", checkout(root)))
    }
}

fn checkout(root: &Path) -> String {
    let real = fastgate_base::path::canonical(root);
    checkout_id(real.as_deref().unwrap_or(root))
}

fn write(path: &Path, pass: &str, counted: Option<Counted>) -> io::Result<()> {
    let record = |pass: &str, counted| {
        let pass = pass.to_owned();
        serde_json::to_vec(&Record { pass, counted }).map_err(io::Error::other)
    };
    let mut bytes = record(if counted.is_some() { pass } else { "" }, counted)?;
    if bytes.len() > MAX_ENTRY {
        bytes = record(pass, None)?;
    }
    let written = super::write_ordinary(path, &bytes);
    if written.is_err() {
        // The record of an older pass must not stand for this one. A full disk still empties it.
        let _ = File::options().write(true).truncate(true).open(path);
    }
    written
}

#[cfg(test)]
mod tests;
