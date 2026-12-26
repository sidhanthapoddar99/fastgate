//! Content evidence for changes Go cannot see. The stamp saves a read only when it was
//! already quiet at the last look. Without a status time every look reads the bytes.

use super::at;
use fastgate_base::fs::{atomic, file, inspect::Identity, regular};
use fastgate_base::{forbidden, hex};
use fastgate_workspace::git::Repo;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::time::SystemTime;

#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct Entry {
    stamp: Identity,
    content: String,
    quiet: bool,
}

impl Entry {
    fn same_key(&self, other: &Self) -> bool {
        self.stamp.size() == other.stamp.size() && self.stamp.modified() == other.stamp.modified()
    }

    fn reusable(&self, last: &Self) -> bool {
        self == last || (!self.quiet && self.same_key(last) && self.content == last.content)
    }

    fn read(
        path: &Path,
        previous: Option<&Self>,
        cutoff: (i64, i64),
        hidden: &mut bool,
    ) -> Result<Option<Self>, String> {
        let meta = match std::fs::metadata(path) {
            Ok(meta) if meta.is_dir() => return Ok(None),
            Ok(meta) if meta.is_file() => meta,
            Ok(_) => return Err(format!("{} is not a regular file", path.display())),
            Err(why) if file::is_absent(&why) => return Ok(None),
            Err(why) => return Err(at(path, &why)),
        };
        let stamp = Identity::from_path(path, &meta).map_err(|why| at(path, &why))?;
        let quiet = stamp
            .changed()
            .is_some_and(|at| at.max(stamp.modified()) < cutoff);
        let content = match previous {
            Some(old) if quiet && old.quiet && old.stamp == stamp => old.content.clone(),
            _ => content(path, &stamp)?,
        };
        let entry = Self {
            stamp,
            content,
            quiet,
        };
        // Go can still find an older result after a removal and a backdated restore.
        // It stores none for files modified in the last two seconds.
        *hidden |= match previous {
            Some(old) if entry.same_key(old) => entry.content != old.content,
            _ => match entry.stamp.changed() {
                Some(at) => at.0.saturating_sub(entry.stamp.modified().0) >= 2,
                None => file::time_of(meta.modified().map_err(|why| at(path, &why))?) < cutoff,
            },
        };
        Ok(Some(entry))
    }
}

fn content(path: &Path, stamp: &Identity) -> Result<String, String> {
    let failed = |why| at(path, &why);
    let real = fastgate_base::path::canonical(path).map_err(failed)?;
    if forbidden(path) || forbidden(&real) {
        // No bytes of a protected input are opened. Any move of its stamp must count.
        if stamp.changed().is_none() {
            return Err("a protected input cannot be compared".into());
        }
        return Ok(hex::encode(Sha256::digest(format!("{stamp:?}"))));
    }
    let mut file = regular::open(&real)
        .ok()
        .flatten()
        .ok_or_else(|| format!("{} could not be read", path.display()))?;
    let moved = || format!("{} changed while it was read", path.display());
    if Identity::from_file(&file).map_err(failed)? != *stamp {
        return Err(moved());
    }
    let mut hash = Sha256::new();
    let mut buffer = [0; 16384];
    loop {
        let n = file.read(&mut buffer).map_err(failed)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    if Identity::from_file(&file).map_err(failed)? != *stamp {
        return Err(moved());
    }
    Ok(hex::encode(hash.finalize()))
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Files {
    seen: BTreeMap<String, Entry>,
    #[serde(skip)]
    pub(super) hidden: bool,
}

impl Files {
    /// The last look before asking Go. A missing or damaged record cannot vouch for any
    /// result, including ones saved by a version that never checked content.
    pub(super) fn load(folder: &Path) -> Option<Self> {
        let bytes = regular::read(&folder.join("files-v1"), 1 << 30).ok()??;
        let (digest, body) = bytes.split_at_checked(32)?;
        (Sha256::digest(body)[..] == *digest).then(|| serde_json::from_slice(body).ok())?
    }

    pub(super) fn keep(&self, folder: &Path, old: Option<&Self>) -> Result<(), String> {
        // A test that touches one input every time need not rewrite the whole index.
        if let Some(old) = old
            && old.seen.len() == self.seen.len()
            && self
                .seen
                .iter()
                .zip(&old.seen)
                .all(|((a, now), (b, last))| a == b && now.reusable(last))
        {
            return Ok(());
        }
        let mut bytes = vec![0; 32];
        serde_json::to_writer(&mut bytes, self).map_err(|e| e.to_string())?;
        let digest = Sha256::digest(&bytes[32..]);
        bytes[..32].copy_from_slice(&digest);
        atomic::write(&folder.join("files-v1"), &bytes)
            .map(drop)
            .map_err(|fault| fault.cause)
    }

    /// Git lists the files again to catch additions and removals. Go keys its own source by
    /// content, except inside testdata where it is just another input.
    pub(super) fn read(root: &Path, previous: Option<&Self>) -> Result<Self, String> {
        let listed = Repo::open_kept(root).and_then(|repo| repo.file_candidates());
        let quiet = file::quiet_before(SystemTime::now());
        let mut files = Self::default();
        for name in listed.map_err(|fault| fault.cause)? {
            if name.ends_with(".go") && !name.split('/').any(|part| part == "testdata") {
                continue;
            }
            let old = previous.and_then(|files| files.seen.get(&name));
            let entry = Entry::read(&root.join(&name), old, quiet, &mut files.hidden)?;
            if let Some(entry) = entry {
                files.seen.insert(name, entry);
            }
        }
        Ok(files)
    }

    pub(super) fn digest(&self) -> String {
        let mut hash = Sha256::new();
        for (name, entry) in &self.seen {
            hash.update(name);
            hash.update([0]);
            hash.update(entry.stamp.size().to_le_bytes());
            let (seconds, nanos) = entry.stamp.modified();
            hash.update(seconds.to_le_bytes());
            hash.update(nanos.to_le_bytes());
            hash.update(&entry.content);
        }
        hex::encode(hash.finalize())[..32].to_owned()
    }

    pub(super) fn changed(&self, after: &Self) -> Option<String> {
        for (name, entry) in &self.seen {
            if after
                .seen
                .get(name)
                .is_none_or(|now| !entry.same_key(now) || entry.content != now.content)
            {
                return Some(name.clone());
            }
        }
        after
            .seen
            .keys()
            .find(|name| !self.seen.contains_key(*name))
            .cloned()
    }
}
