use super::{Unkeyable, source::hash_revision};
use rustix::fs::{self, AtFlags, FileType, Mode, OFlags, ResolveFlags};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs::File, io::Read, path::PathBuf, time::Instant};

pub(super) fn paths(loaded: &fast_gate_config::Loaded) -> BTreeSet<PathBuf> {
    loaded
        .layers
        .iter()
        .filter_map(|layer| layer.file.clone())
        .chain(loaded.includes.iter().cloned())
        .collect()
}

pub(super) fn snapshot(
    paths: &BTreeSet<PathBuf>,
    deadline: Instant,
) -> Result<[u8; 32], Unkeyable> {
    let mut result = Sha256::new();
    for path in paths {
        fast_gate_observe::probe::remaining(deadline).map_err(|_| unavailable())?;
        if fast_gate_observe::forbidden(path) {
            return Err(unavailable());
        }
        let fd = fs::openat2(
            fs::CWD,
            path,
            OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .map_err(|_| unavailable())?;
        let before = fs::fstat(&fd).map_err(|_| unavailable())?;
        if FileType::from_raw_mode(before.st_mode) != FileType::RegularFile || before.st_nlink != 1
        {
            return Err(unavailable());
        }
        let length = u64::try_from(before.st_size).map_err(|_| unavailable())?;
        let file = File::from(fd);
        let expected = revision(&before);
        let digest = content(&file, length, deadline)?;
        let read = fs::fstat(&file).map_err(|_| unavailable())?;
        let named =
            fs::statat(fs::CWD, path, AtFlags::SYMLINK_NOFOLLOW).map_err(|_| unavailable())?;
        if expected != revision(&read) || expected != revision(&named) {
            return Err(unavailable());
        }
        result.update(expected);
        result.update(digest);
    }
    Ok(result.finalize().into())
}

fn revision(stat: &fs::Stat) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash_revision(&mut hash, stat);
    hash.finalize().into()
}

fn content(file: &File, length: u64, deadline: Instant) -> Result<[u8; 32], Unkeyable> {
    let mut input = file.take(length + 1);
    let mut bytes = [0; 8192];
    let mut digest = Sha256::new();
    loop {
        fast_gate_observe::probe::remaining(deadline).map_err(|_| unavailable())?;
        let count = input.read(&mut bytes).map_err(|_| unavailable())?;
        if count == 0 {
            break;
        }
        digest.update(&bytes[..count]);
    }
    if input.limit() != 1 {
        return Err(unavailable());
    }
    Ok(digest.finalize().into())
}

fn unavailable() -> Unkeyable {
    Unkeyable("a recipe file could not be verified for credit".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, time::Duration};

    #[test]
    fn restoring_a_recipe_value_changes_its_credit_revision() {
        let temp = tempfile::tempdir().unwrap();
        let layer = temp.path().join("local-config.toml");
        fs::write(&layer, "strict = true").unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        let files = BTreeSet::from([layer.clone()]);
        let before = snapshot(&files, until).unwrap();
        // Replace the name twice. The final content has the original digest,
        // but the receipt must also compare file identity and ctime.
        let old = File::open(&layer).unwrap();
        let replacement = temp.path().join("replacement.toml");
        fs::write(&replacement, "strict = false").unwrap();
        fs::rename(&replacement, &layer).unwrap();
        fs::write(&replacement, "strict = true").unwrap();
        fs::rename(&replacement, &layer).unwrap();
        assert_ne!(snapshot(&files, until).unwrap(), before);
        drop(old);
    }
}
