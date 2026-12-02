//! Reclaim retired artifacts while holding the same cache pin as their writers.

use super::{Identity, Store, disk, journal, sum, tree};
use rustix::fs::OFlags;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

const RECEIPT: &str = "test-binaries.json";
const MAX_RECEIPT: u64 = 2 << 20;

#[derive(Debug, Default, Serialize)]
pub struct Report {
    pub removed_sessions: u64,
    pub removed_test_binaries: u64,
    pub reclaimed_bytes: u64,
    pub kept: Vec<Kept>,
}

#[derive(Debug, Serialize)]
pub struct Kept {
    pub cache: String,
    pub reason: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Binary {
    path: PathBuf,
    marker: PathBuf,
    identity: Identity,
}

pub(super) fn remember(bucket: &Path, target: &Path) -> io::Result<()> {
    let mut noted = read_receipt(bucket)?;
    noted.retain(|item| {
        verified_path(target, &item.path)
            .and_then(|path| regular(&path))
            .unwrap_or(false)
    });
    for binary in binaries(target)? {
        if let Some(old) = noted.iter_mut().find(|old| old.path == binary.path) {
            *old = binary;
        } else {
            noted.push(binary);
        }
    }
    let data = serde_json::to_vec(&noted)?;
    if data.len() as u64 > MAX_RECEIPT {
        // A receipt we cannot read whole will never justify removing an executable.
        return Ok(());
    }
    let temp = tempfile::NamedTempFile::new_in(bucket)?;
    fs::write(temp.path(), data)?;
    temp.persist(bucket.join(RECEIPT))?;
    Ok(())
}

pub fn run(store: Option<&Store>) -> io::Result<Report> {
    let mut report = Report::default();
    let Some(store) = store else {
        return Ok(report);
    };
    let root = disk::path(store);
    if !disk::exists(&root)? {
        return Ok(report);
    }
    let _catalogue = disk::lock_catalogue(&root)?;
    let boot = crate::store::boot_id().map_err(|fault| super::diagnostic(*fault))?;
    for item in root.read_dir()? {
        let item = item?;
        let bucket = item.path();
        let action = if journal::pending(&bucket) {
            recover_stage(store, &bucket, boot, &mut report)
        } else {
            prune_one(store, &bucket, boot, &mut report)
        };
        if let Err(error) = action {
            report.kept.push(Kept {
                cache: item.file_name().to_string_lossy().into_owned(),
                reason: error.to_string(),
            });
        }
    }
    Ok(report)
}

fn recover_stage(store: &Store, bucket: &Path, boot: &str, report: &mut Report) -> io::Result<()> {
    let before = disk::occupied(bucket)?;
    journal::recover(store, bucket, boot)?;
    let after = disk::occupied(bucket)?;
    report.reclaimed_bytes = sum(report.reclaimed_bytes, before.saturating_sub(after))?;
    Ok(())
}

fn prune_one(store: &Store, bucket: &Path, boot: &str, report: &mut Report) -> io::Result<()> {
    let pin = disk::pin(bucket).map_err(|error| {
        if error.kind() == io::ErrorKind::WouldBlock {
            io::Error::other("the cache is still pinned by its writer")
        } else {
            error
        }
    })?;
    let pinned = tree::Bucket::open(bucket)?;
    disk::verify_pin(&pinned, &pin)?;
    let entry = disk::entry_at(&pinned, bucket, boot)?;
    if !super::writer_retired(store, &entry) {
        return Err(io::Error::other(
            "the cache writer has not proved retirement",
        ));
    }
    let payload = bucket.join(disk::PAYLOAD);
    let target = tree::Target::open(&pinned, entry.payload)?;
    let _cargo = target.lock_cargo()?;
    let before = target.allocated()?;
    let removed = prune_artifacts(bucket, &payload, &target, report);
    let after = target.allocated()?;
    report.reclaimed_bytes = sum(report.reclaimed_bytes, before.saturating_sub(after))?;
    removed
}

fn prune_artifacts(
    bucket: &Path,
    payload: &Path,
    target: &tree::Target,
    report: &mut Report,
) -> io::Result<()> {
    for dir in find_incremental(payload)? {
        for krate in dirs(&dir)? {
            report.removed_sessions += prune_sessions(payload, &krate, target)?;
        }
    }
    for item in read_receipt(bucket)? {
        if remove_binary(target, &item)? {
            report.removed_test_binaries += 1;
        }
    }
    Ok(())
}

/// The Cargo layout records each unit in profile/build/package/unit. Leave unknown layouts alone.
fn binaries(target: &Path) -> io::Result<Vec<Binary>> {
    let mut found = Vec::new();
    for profile in profiles(target)? {
        for unit in units(&profile)? {
            if let Some(hash) = unit.file_name().and_then(|name| name.to_str())
                && hash.len() == 16
                && hash.bytes().all(|byte| byte.is_ascii_hexdigit())
            {
                found.extend(unit_binaries(target, &unit, hash)?);
            }
        }
    }
    Ok(found)
}

fn unit_binaries(target: &Path, unit: &Path, hash: &str) -> io::Result<Vec<Binary>> {
    let fingerprint = unit.join("fingerprint");
    let mut result = Vec::new();
    for marker in entries(&fingerprint)? {
        let Some(file) = marker.file_name().and_then(|os| os.to_str()) else {
            continue;
        };
        let Some(test) = ["test-integration-test-", "test-bin-", "test-lib-"]
            .iter()
            .find_map(|prefix| file.strip_prefix(prefix))
        else {
            continue;
        };
        if !test
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
            || !regular(&marker)?
        {
            continue;
        }
        let executable = format!("{}-{hash}", test.replace('-', "_"));
        let path = unit.join("out").join(executable);
        if let Ok(meta) = path.symlink_metadata()
            && meta.is_file()
            && meta.mode() & 0o111 != 0
        {
            result.push(Binary {
                path: relative(target, &path)?,
                marker: relative(target, &marker)?,
                identity: Identity::of(&meta),
            });
        }
    }
    Ok(result)
}

fn remove_binary(target: &tree::Target, item: &Binary) -> io::Result<bool> {
    let fingerprints = item
        .marker
        .parent()
        .ok_or_else(|| io::Error::other("no fingerprint parent"))?;
    // A live fingerprint or an unknown entry can still make Cargo reuse this unit.
    if target.has_entries(fingerprints)? {
        return Ok(false);
    }
    match target.remove_unlinked_file(&item.path, item.identity) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        result => result,
    }
}

fn find_incremental(target: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    // Cargo supports a profile-level or per-unit incremental directory.
    for profile in profiles(target)? {
        let locations = units(&profile)?.into_iter().chain([profile]);
        for dir in locations.map(|path| path.join("incremental")) {
            if dir.symlink_metadata().is_ok_and(|m| m.is_dir()) {
                found.push(dir);
            }
        }
    }
    Ok(found)
}

fn profiles(target: &Path) -> io::Result<Vec<PathBuf>> {
    let mut all = Vec::new();
    for namespace in dirs(target)? {
        all.extend(dirs(&namespace)?);
    }
    Ok(all)
}

fn units(profile: &Path) -> io::Result<Vec<PathBuf>> {
    let mut all = Vec::new();
    for package in dirs(&profile.join("build"))? {
        all.extend(dirs(&package)?);
    }
    Ok(all)
}

fn prune_sessions(payload: &Path, krate: &Path, target: &tree::Target) -> io::Result<u64> {
    let mut finished: Vec<_> = dirs(krate)?
        .into_iter()
        .filter_map(|path| session(&path).map(|(when, lock)| (when, path, lock)))
        .collect();
    finished.sort_by_key(|(time, _, _)| *time);
    let Some((newest, path, latest_lock)) = finished.pop() else {
        return Ok(0);
    };
    if !regular(&path.join("dep-graph.bin"))? || !regular(&path.join("work-products.bin"))? {
        return Ok(0);
    }
    let Ok(_current) = lock_session(&latest_lock) else {
        return Ok(0);
    };
    let mut removed = 0_u64;
    for (when, path, lock) in finished {
        if when >= newest {
            continue;
        }
        let before = Identity::of(&path.symlink_metadata()?);
        if let Ok(_held) = lock_session(&lock)
            && path
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir() && Identity::of(&m) == before)
        {
            target.remove_dir(&relative(payload, &path)?, before)?;
            removed += 1;
        }
    }
    Ok(removed)
}

fn session(path: &Path) -> Option<(u64, PathBuf)> {
    let (time, lock) = parse_session(path.file_name()?.to_str()?)?;
    Some((time, path.with_file_name(lock)))
}

pub(super) fn parse_session(name: &str) -> Option<(u64, String)> {
    let (time, lock, working) = parse_session_name(name)?;
    (!working).then_some((time, lock))
}

pub(super) fn parse_session_name(name: &str) -> Option<(u64, String, bool)> {
    let [kind, when, seed, checksum] = name.split('-').collect::<Vec<_>>().try_into().ok()?;
    if kind != "s" || seed.is_empty() || checksum.is_empty() {
        return None;
    }
    let time = u64::from_str_radix(when, 36).ok()?;
    let _ = u64::from_str_radix(seed, 36).ok()?;
    let working = checksum == "working";
    if !working {
        let _ = u128::from_str_radix(checksum, 36).ok()?;
    }
    Some((time, format!("s-{when}-{seed}.lock"), working))
}

fn lock_session(path: &Path) -> io::Result<fast_gate_home::flock::FileLock> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(
            "the incremental lock is not a regular file",
        ));
    }
    Ok(fast_gate_home::flock::FileLock::try_exclusive(file)?)
}

fn read_receipt(bucket: &Path) -> io::Result<Vec<Binary>> {
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits() as i32)
        .open(bucket.join(RECEIPT))
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > MAX_RECEIPT {
        return Err(io::Error::other(
            "the binary receipt is not a bounded regular file",
        ));
    }
    Ok(serde_json::from_reader(file.take(MAX_RECEIPT))?)
}

fn verified_path(root: &Path, rel: &Path) -> io::Result<PathBuf> {
    let mut full = root.to_path_buf();
    let mut parts = rel.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(part) = part else {
            return Err(io::Error::other(
                "the artifact receipt is outside its target",
            ));
        };
        full.push(part);
        if parts.peek().is_some() {
            match full.symlink_metadata() {
                Ok(meta) if meta.is_dir() => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                _ => return Err(io::Error::other("an artifact parent was replaced")),
            }
        }
    }
    Ok(full)
}

fn relative(root: &Path, path: &Path) -> io::Result<PathBuf> {
    path.strip_prefix(root)
        .map(Path::to_path_buf)
        .map_err(io::Error::other)
}

fn regular(path: &Path) -> io::Result<bool> {
    match path.symlink_metadata() {
        Ok(meta) => Ok(meta.is_file()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn entries(path: &Path) -> io::Result<Vec<PathBuf>> {
    match path.symlink_metadata() {
        Ok(meta) if meta.is_dir() => fs::read_dir(path)?
            .map(|item| item.map(|entry| entry.path()))
            .collect(),
        Ok(_) => Err(io::Error::other(
            "an artifact directory is not a real directory",
        )),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

fn dirs(path: &Path) -> io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in entries(path)? {
        if entry.symlink_metadata()?.is_dir() {
            found.push(entry);
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn prune_waits_for_retirement_and_keeps_current_and_linked_artifacts() {
        let f = crate::builds::fixture_tmpfs();
        let store = Store::at(&f.path().join("queue")).expect("queue");
        let cache = super::super::claim(&store, 1 << 20, 1 << 19, f.path(), None).expect("cache");
        let target = cache.directory();
        let bucket = target.parent().expect("cache parent");
        let profile = target.join("namespace/debug");
        let retired = binary(&profile, "1111111111111111");
        let held_link = binary(&profile, "2222222222222222");
        let current = binary(&profile, "3333333333333333");
        let link = held_link.with_extension("used");
        fs::hard_link(&held_link, &link).expect("other live artifact name");
        remember(bucket, target).expect("record completed tests");
        for old in [&retired, &held_link] {
            let unit = old.parent().and_then(Path::parent).expect("unit");
            fs::remove_dir_all(unit.join("fingerprint")).expect("superseded unit");
        }

        let krate = profile.join("incremental/sample-unit");
        let previous = krate.join("s-a-1-c");
        let latest = krate.join("s-b-2-d");
        let unfinished = krate.join("s-c-3-working");
        for path in [&previous, &latest, &unfinished] {
            fs::create_dir_all(path).expect("session");
            fs::write(path.join("dep-graph.bin"), [3; 4096]).expect("graph");
            fs::write(path.join("work-products.bin"), [1; 4096]).expect("work products");
        }
        fs::write(krate.join("s-a-1.lock"), []).expect("previous lock");
        fs::write(krate.join("s-b-2.lock"), []).expect("current lock");
        let busy = run(Some(&store)).expect("prune while the producer owns its pin");
        assert_eq!(busy.removed_sessions, 0);
        assert_eq!(busy.removed_test_binaries, 0);
        assert_eq!(busy.kept.len(), 1);
        drop(cache);

        let result = run(Some(&store)).expect("prune after retirement");
        assert_eq!(result.removed_sessions, 1);
        assert_eq!(result.removed_test_binaries, 1);
        assert!(result.reclaimed_bytes >= 4096);
        assert!(!retired.exists() && !previous.exists());
        assert!(held_link.is_file() && link.is_file());
        assert!(current.is_file() && latest.is_dir() && unfinished.is_dir());
    }

    fn binary(profile: &Path, hash: &str) -> PathBuf {
        let unit = profile.join("build/package").join(hash);
        fs::create_dir_all(unit.join("fingerprint")).expect("fingerprint folder");
        fs::create_dir_all(unit.join("out")).expect("output folder");
        fs::write(
            unit.join("fingerprint/test-integration-test-testname"),
            "fingerprint",
        )
        .expect("fingerprint");
        let exe = unit.join("out").join(format!("testname-{hash}"));
        fs::write(&exe, [7; 4096]).expect("binary");
        fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).expect("executable");
        exe
    }
}
