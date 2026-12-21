//! Only in-flight copies have a marker. An abandoned one can therefore be
//! found even when the next build uses a different key.
use super::{Claimed, Dir, FileLock, Path, RECEIPT, Seal, open, remove};

pub(super) fn sweep(pending: &Claimed, cache: &Path, own: &str) -> Result<(), String> {
    let entries = Dir::open_unlinked(pending.path())
        .and_then(|d| d.names())
        .map_err(|_| "cannot list pending preparations")?;
    for key in entries {
        if key == own || key.len() != 64 || !key.bytes().all(|c| c.is_ascii_hexdigit()) {
            continue;
        }
        let Ok((root, file)) = open(&cache.join(&key)) else {
            continue;
        };
        let Ok(_lock) = FileLock::try_exclusive(file) else {
            continue;
        };
        // Another key can remain quarantined without denying this build.
        let _ = recover(pending, &root, &key);
    }
    Ok(())
}

/// Called with the key locked. Never remove the generation that won
/// publication, including a crash between rename and marker removal.
pub(super) fn recover(pending: &Claimed, root: &Claimed, key: &str) -> Result<(), String> {
    let Some(record) = pending.read_bounded(key, 4096)? else {
        return Ok(());
    };
    let seal: Seal = serde_json::from_slice(&record).map_err(|_| "invalid pending preparation")?;
    if let Some(bytes) = root.read_bounded(RECEIPT, 4096)?
        && let Ok(ready) = serde_json::from_slice::<Seal>(&bytes)
        && ready.generation == seal.generation
    {
        if ready.id != seal.id {
            return Err("prepared generation changed ownership".into());
        }
        return pending.remove(key);
    }
    let path = root.path().join(seal.generation.as_str());
    if path
        .try_exists()
        .map_err(|_| "cannot inspect incomplete preparation")?
    {
        remove(&Claimed::reopen_claim(&path, seal.id)?)?;
    }
    pending.remove(key)
}
