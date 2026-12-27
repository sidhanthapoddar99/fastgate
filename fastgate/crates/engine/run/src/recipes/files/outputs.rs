//! What a recipe wrote, and which outputs still match a previous observation.

use super::{Files, READ, feed, on_threads, told};
use fastgate_base::fs::file;
use fastgate_base::hex;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

const ASKED: usize = 1000;

/// The state of each output in name order, taken before reading any content. A recent
/// change makes only that file uncertain, but rules out the shortcut for the entire set.
pub(in crate::recipes) struct Seen {
    pub(in crate::recipes) whole: Option<String>,
    states: Vec<State>,
}

struct State {
    stamp: Option<[u8; 32]>,
    executable: bool,
}

pub(in crate::recipes) fn seen(root: &Path, files: &BTreeSet<String>) -> Result<Arc<Seen>, String> {
    seen_at(root, files, SystemTime::now())
}

fn seen_at(root: &Path, files: &BTreeSet<String>, now: SystemTime) -> Result<Arc<Seen>, String> {
    let quiet = file::quiet_before(now);
    let files: Vec<&String> = files.iter().collect();
    let state = |path: &&String| {
        let (mut hash, full) = (Sha256::new(), root.join(path));
        let meta = full.symlink_metadata().map_err(|why| told(path, &why))?;
        let mut steady = feed_state(&mut hash, path, &meta) < quiet;
        let mut executable = executes(&meta);
        if meta.is_symlink()
            && let Ok(behind) = full.metadata()
            && !behind.is_dir()
        {
            steady &= feed_state(&mut hash, path, &behind) < quiet;
            executable = executes(&behind);
        }
        // Include this even when false so neither shortcut can accept an older,
        // byte-only content digest. The whole-set stamp is made from these stamps.
        hash.update([u8::from(executable)]);
        Ok(State {
            stamp: steady.then(|| hash.finalize().into()),
            executable,
        })
    };
    let states = on_threads((&files, ASKED), state)?;
    let whole = states.iter().try_fold(Sha256::new(), |mut hash, state| {
        hash.update(state.stamp.as_ref()?);
        Some(hash)
    });
    let whole = whole.map(|hash| hex::encode(hash.finalize()));
    Ok(Arc::new(Seen { whole, states }))
}

fn executes(meta: &std::fs::Metadata) -> bool {
    meta.is_file() && file::executable(file::attributes(meta))
}

/// The content of `files`, whose state is `seen`, without reading one when `prior` saw the same.
pub(in crate::recipes) fn look(
    root: &Path,
    (files, seen): (&BTreeSet<String>, &Seen),
    prior: Option<&Files>,
) -> Result<Files, String> {
    look_with(root, (files, seen), prior, feed_content)
}

fn look_with(
    root: &Path,
    (files, seen): (&BTreeSet<String>, &Seen),
    prior: Option<&Files>,
    read: impl Fn(&mut Sha256, &Path) -> std::io::Result<()> + Sync,
) -> Result<Files, String> {
    if let Some(prior) = prior.filter(|prior| seen.whole.is_some() && prior.seen == seen.whole) {
        return Ok(prior.clone());
    }
    let mut made = Files {
        seen: seen.whole.clone(),
        ..Files::default()
    };
    let mut changed = Vec::new();
    let mut stable = BTreeMap::new();
    for (path, state) in files.iter().zip(&seen.states) {
        let Some(stamp) = state.stamp else {
            changed.push((path, state.executable));
            continue;
        };
        let stamp = hex::encode(stamp);
        let same = prior.filter(|old| old.stable.get(path) == Some(&stamp));
        if let Some(content) = same.and_then(|old| old.each.get(path)) {
            made.each.insert(path.clone(), content.clone());
        } else {
            changed.push((path, state.executable));
        }
        stable.insert(path.clone(), stamp);
    }
    let digest = |(path, executable): &(&String, bool)| {
        let mut hash = Sha256::new_with_prefix([u8::from(*executable)]);
        read(&mut hash, &root.join(path)).map_err(|why| told(path, &why))?;
        Ok(((*path).clone(), hex::encode(hash.finalize())))
    };
    made.each.extend(on_threads((&changed, READ), digest)?);
    made.stable = Arc::new(stable);
    Ok(made)
}

fn feed_content(hash: &mut Sha256, path: &Path) -> std::io::Result<()> {
    if path.symlink_metadata()?.is_symlink() {
        let to = std::fs::read_link(path)?;
        feed(hash, to.as_os_str().as_encoded_bytes());
        if !path.exists() || path.is_dir() {
            return Ok(());
        }
    }
    let mut file = std::fs::File::open(path)?;
    let mut own = Sha256::new();
    let mut part = vec![0; 64 << 10];
    loop {
        match file.read(&mut part)? {
            0 => break,
            read => own.update(&part[..read]),
        }
    }
    hash.update(own.finalize());
    Ok(())
}

/// Adds what the file system says of a file, and gives the time of its last change of any kind. A
/// system that keeps no such time says that the file changed just now.
fn feed_state(hash: &mut Sha256, path: &str, meta: &std::fs::Metadata) -> (i64, i64) {
    let (written, changed) = (file::modified(meta), file::changed(meta));
    feed(hash, path.as_bytes());
    hash.update(meta.len().to_le_bytes());
    hash.update(file::attributes(meta).to_le_bytes());
    for (seconds, rest) in [Some(written), changed].into_iter().flatten() {
        hash.update(seconds.to_le_bytes());
        hash.update(rest.to_le_bytes());
    }
    changed.map_or((i64::MAX, 0), |changed| changed.max(written))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::sync::Mutex;

    #[test]
    fn a_young_output_does_not_cost_a_read_of_its_settled_neighbour() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let names = BTreeSet::from(["young".to_owned(), "old".to_owned()]);
        for name in &names {
            std::fs::write(root.join(name), "one").unwrap();
        }
        // Move the observation clock ahead so the first look sees settled files without a wait.
        let now = SystemTime::now() + file::QUIET * 10;
        let inspect = |prior: Option<&Files>| {
            let seen = seen_at(root, &names, now).unwrap();
            let reads = Mutex::new(Vec::new());
            let found = look_with(root, (&names, &seen), prior, |hash, path| {
                reads.lock().unwrap().push(path.to_owned());
                feed_content(hash, path)
            });
            (found.unwrap(), reads.into_inner().unwrap())
        };
        let (before, reads) = inspect(None);
        assert_eq!(reads.len(), 2);
        let young = root.join("young");
        let edit = |content: &str| {
            std::fs::write(&young, content).unwrap();
            std::fs::File::open(&young)
                .unwrap()
                .set_modified(now)
                .unwrap();
        };
        edit("two");
        let (first, reads) = inspect(Some(&before));
        assert_eq!(reads, std::slice::from_ref(&young));
        edit("six");
        let (second, reads) = inspect(Some(&first));
        assert_eq!(reads, [young]);
        assert_ne!(before.each["young"], first.each["young"]);
        assert_ne!(first.each["young"], second.each["young"]);
    }

    #[test]
    fn a_record_without_execute_bits_cannot_supply_a_settled_digest() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let path = root.join("tool");
        std::fs::write(&path, "same bytes").unwrap();
        let names = BTreeSet::from(["tool".to_owned()]);
        let now = SystemTime::now() + file::QUIET * 10;
        let seen = seen_at(root, &names, now).unwrap();
        let fresh = look(root, (&names, &seen), None).unwrap();

        // Recreate the two shortcuts and the byte-only content of the previous format.
        let mut state = Sha256::new();
        feed_state(&mut state, "tool", &path.metadata().unwrap());
        let stamp = state.finalize();
        let mut content = Sha256::new();
        feed_content(&mut content, &path).unwrap();
        let mut old = Files {
            seen: Some(hex::encode(Sha256::digest(stamp))),
            stable: Arc::new(BTreeMap::from([("tool".into(), hex::encode(stamp))])),
            each: BTreeMap::from([("tool".into(), hex::encode(content.finalize()))]),
        };
        assert_ne!(old.content(&[]), fresh.content(&[]));
        assert_eq!(look(root, (&names, &seen), Some(&old)).unwrap(), fresh);
        old.seen = None;
        assert_eq!(look(root, (&names, &seen), Some(&old)).unwrap(), fresh);
    }
}
