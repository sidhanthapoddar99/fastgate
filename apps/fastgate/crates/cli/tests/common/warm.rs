//! Warm a fixture without losing the evidence from a missed attempt.

use super::Sample;
use fastgate_answer::{Coarse, Kind, Stamp};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{CWD, Dir, Mode, OFlags, ResolveFlags, openat, openat2};
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const ATTEMPTS: usize = 6;
const METADATA: OFlags = OFlags::PATH.union(OFlags::NOFOLLOW).union(OFlags::CLOEXEC);

/// Wait for the fixture's setup writes to pass the same ctime test as native pass credit.
/// Only walk private inputs while the fixture has no child changing them.
pub fn settle_inputs(sample: &Sample, extra: &[&Path]) {
    super::scratch_runtime(sample.home.path());
    let mut pending = Vec::new();
    for root in [sample.dir.path(), sample.home.path()]
        .into_iter()
        .chain(extra.iter().copied())
    {
        assert!(!fastgate_tree::forbidden(root));
        let node = openat2(
            CWD,
            root,
            METADATA,
            Mode::empty(),
            ResolveFlags::NO_SYMLINKS,
        )
        .unwrap_or_else(|error| panic!("open fixture root {}: {error}", root.display()));
        collect(node, root, &mut pending);
    }
    settle_stamps(pending);
}

/// Wait for metadata on a fixture held by descriptor, even if its path has become inaccessible.
pub fn settle_input(input: impl AsFd, path: &Path) {
    let stamp = Stamp::of(input)
        .unwrap_or_else(|error| panic!("stamp fixture input {}: {error}", path.display()));
    settle_stamps(vec![(path.to_owned(), stamp)]);
}

fn settle_stamps(mut pending: Vec<(PathBuf, Stamp)>) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let now = Coarse::now();
        pending.retain(|(_, stamp)| !stamp.settled(now));
        let Some((path, _)) = pending.first() else {
            return;
        };
        assert!(
            Instant::now() < deadline,
            "{} fixture inputs did not settle, including {}",
            pending.len(),
            path.display(),
        );
        std::thread::park_timeout(Duration::from_millis(2));
    }
}

fn collect(node: OwnedFd, path: &Path, stamps: &mut Vec<(PathBuf, Stamp)>) {
    let stamp = Stamp::of(&node)
        .unwrap_or_else(|error| panic!("stamp fixture input {}: {error}", path.display()));
    stamps.push((path.to_owned(), stamp));
    if stamp.kind() == Kind::Directory {
        let dir = openat(
            &node,
            ".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .and_then(Dir::new)
        .unwrap_or_else(|error| panic!("list fixture directory {}: {error}", path.display()));
        for entry in dir {
            let entry = entry.unwrap();
            let name = entry.file_name();
            let bytes = name.to_bytes();
            let component = Path::new(OsStr::from_bytes(bytes));
            if bytes != b"." && bytes != b".." && !fastgate_tree::forbidden(component) {
                let child = path.join(component);
                let fd = openat2(&node, name, METADATA, Mode::empty(), ResolveFlags::NO_XDEV)
                    .unwrap_or_else(|error| {
                        panic!("open fixture input {}: {error}", child.display())
                    });
                collect(fd, &child, stamps);
            }
        }
    }
}

/// A folder that only `test` writes to, for a fixture with inputs outside its checkout. Native
/// pass credit refuses an outside input when any folder above it changed during the check. The
/// shared fixture folder changes whenever another test makes or removes a sample, so this folder
/// sits beside it, not inside it. A fixture puts its checkout and its outside inputs here before
/// it warms up, and nothing else writes here while it runs.
pub fn quiet_folder(test: &str) -> PathBuf {
    let shared = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let target = shared.parent().expect("the Cargo target folder");
    let folder = target.join("quiet-fixtures").join(test);
    std::fs::create_dir_all(&folder).expect("a quiet fixture folder");
    folder
}

#[track_caller]
pub fn until_hit(
    sample: &Sample,
    extra: &[&Path],
    mut check: impl FnMut() -> Value,
    hit: impl Fn(&Value) -> bool,
) -> Value {
    settle_inputs(sample, extra);
    let mut history = Vec::with_capacity(ATTEMPTS);
    for _ in 0..ATTEMPTS {
        let report = check();
        if hit(&report) {
            return report;
        }
        history.push(cache_notes(&report));
    }
    panic!("warm-up failed after {ATTEMPTS} checks. Cache notes by attempt:\n{history:#?}");
}

#[track_caller]
pub fn assert_hit(doc: Value, hit: impl FnOnce(&Value) -> bool) -> Value {
    assert!(
        hit(&doc),
        "expected a hit on this check: {:#}",
        cache_notes(&doc)
    );
    doc
}

fn cache_notes(report: &Value) -> Value {
    let rungs: Vec<_> = report["rungs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|rung| {
            let details = rung.get("details")?.as_object()?;
            Some(json!({
                "rung": rung["name"],
                "cache": details.get("cache"),
                "diagnostics": details.get("diagnostics"),
            }))
        })
        .collect();
    json!({
        "cache": report["cache"],
        "diagnostics": report["diagnostics"],
        "rungs": rungs,
    })
}
