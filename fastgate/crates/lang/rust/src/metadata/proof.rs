//! What a `cargo metadata` answer rests on, so a kept answer is taken only while a new call would
//! say the same. Anything unsure gives no proof, and then Cargo is asked again.

mod globs;

use super::graph;
use fastgate_base::fs::inspect::Identity;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::collections::btree_map::{BTreeMap, Entry};
use std::fs::Metadata;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The state of each file and folder an answer rests on, by path.
pub(crate) type Stamps = BTreeMap<PathBuf, Value>;

/// Two writes within one tick of the file system's clock leave the same times, and two seconds
/// cover the coarsest clock, which FAT has. A file this new when a call began may have changed
/// after Cargo read it.
const QUIET: Duration = Duration::from_secs(2);

/// The moment before which a file must have had its last change, to be the one that a call
/// beginning now reads. A clock before 1970 makes no file old enough.
pub(crate) fn quiet_before_now() -> (i64, i64) {
    let quiet = SystemTime::now().checked_sub(QUIET);
    let since = quiet.and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    since.map_or((i64::MIN, 0), |at| {
        (at.as_secs().cast_signed(), at.subsec_nanos().into())
    })
}

/// Cargo's configs from `cwd` up and in the home that `given` places, with the files they include.
/// `given` says what a variable holds for Cargo. One that is absent counts as absent, so one that
/// appears shows. `None` when one is newer than `before`.
pub(crate) fn configs_with(
    cwd: &Path,
    before: (i64, i64),
    given: impl Fn(&str) -> Option<std::ffi::OsString>,
) -> Option<Stamps> {
    let configs = crate::inputs::cargo_configs_from(cwd, given).ok()?;
    configs
        .into_iter()
        .map(|path| or_absent(&path, Some(before)).map(|state| (path, state)))
        .collect()
}

/// The state of everything `answer` rests on: its [`manifests`], and for a package that no registry
/// or Git checkout holds, also the files that Cargo makes a target of by their place alone. `None`
/// when one cannot be read, or is newer than `before`, so Cargo may have read it as it was earlier.
pub(crate) fn workspace(answer: &graph::Metadata, before: Option<(i64, i64)>) -> Option<Stamps> {
    let mut files = manifests(answer, before)?;
    for package in answer.packages.iter().filter(|one| one.source.is_none()) {
        let folder = package.manifest_path.parent()?;
        let sources = package.targets.iter().map(|target| &*target.src_path);
        let places = places(folder, &sources.collect(), before)?;
        files.insert(folder.join("src"), json!(places));
    }
    Some(files)
}

/// The state of the manifests of `answer`: the workspace's with the folders its member globs could
/// pick, the lock file and each package's. For a package that no registry or Git checkout holds,
/// also the manifests above, present or absent, because one of them can be its workspace. `None`
/// when one cannot be read or is newer than `before`, or when a glob or a package's workspace lies
/// too far to list.
pub(crate) fn manifests(answer: &graph::Metadata, before: Option<(i64, i64)>) -> Option<Stamps> {
    let root = answer.workspace_root.join("Cargo.toml");
    let folders = globs::member_folders(&answer.workspace_root, &root, before)?;
    let mut files = Stamps::new();
    for package in &answer.packages {
        let manifest = &package.manifest_path;
        files.insert(manifest.clone(), stamp(manifest, before)?);
        if package.source.is_none() {
            if !answer.workspace_members.contains(&package.id) && names_workspace(manifest)? {
                return None;
            }
            above(manifest.parent()?, &mut files, before)?;
        }
    }
    let lockfile = answer.workspace_root.join("Cargo.lock");
    files.insert(lockfile.clone(), or_absent(&lockfile, before)?);
    // Last, because the root may be a package too, and its plain state would drop the folders.
    let workspace = json!({ "file": stamp(&root, before)?, "members": folders });
    files.insert(root, workspace);
    Some(files)
}

/// Adds the state of the manifest of each folder above `folder`.
fn above(folder: &Path, files: &mut Stamps, before: Option<(i64, i64)>) -> Option<()> {
    for above in folder.ancestors().skip(1) {
        if let Entry::Vacant(manifest) = files.entry(above.join("Cargo.toml")) {
            let state = or_absent(manifest.key(), before)?;
            manifest.insert(state);
        }
    }
    Some(())
}

/// Whether the package of `manifest` says itself where its workspace is.
fn names_workspace(manifest: &Path) -> Option<bool> {
    let document = crate::inputs::document(manifest).ok()??;
    Some(document.get("package")?.get("workspace").is_some())
}

/// The files of the package at `folder` that Cargo makes a target of by their place alone. `None`
/// when the answer's target `sources` do not fit them: a source is gone, or a file that no target
/// names is newer than `before`.
fn places(
    folder: &Path,
    sources: &BTreeSet<&Path>,
    before: Option<(i64, i64)>,
) -> Option<BTreeSet<PathBuf>> {
    let mut found: BTreeSet<PathBuf> = ["build.rs", "src/lib.rs", "src/main.rs"]
        .map(|name| folder.join(name))
        .into_iter()
        .filter(|path| path.is_file())
        .collect();
    for name in ["src/bin", "tests", "examples", "benches"] {
        let entries = match std::fs::read_dir(folder.join(name)) {
            Ok(entries) => entries,
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        for entry in entries {
            let path = entry.ok()?.path();
            let nested = path.join("main.rs");
            if path.extension().is_some_and(|extension| extension == "rs") {
                found.insert(path);
            } else if nested.is_file() {
                found.insert(nested);
            }
        }
    }
    if before.is_some() {
        let unnamed = found
            .iter()
            .filter(|path| !sources.contains(path.as_path()));
        for path in unnamed {
            stamp(path, before)?;
        }
    }
    (sources.iter().all(|path| path.is_file())).then_some(found)
}

/// The state of the file at `path`. `None` for anything else, a link included, for a file that
/// cannot be read, and for one that changed at or after `before`.
fn stamp(path: &Path, before: Option<(i64, i64)>) -> Option<Value> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    serde_json::to_value(settled(path, &meta, before)?).ok()
}

/// [`stamp`], where a path with nothing there is a state too.
fn or_absent(path: &Path, before: Option<(i64, i64)>) -> Option<Value> {
    match std::fs::symlink_metadata(path) {
        Err(why) if why.kind() == std::io::ErrorKind::NotFound => Some(Value::Null),
        _ => stamp(path, before),
    }
}

/// The identity of the entry at `path`, unless it changed at or after `before`.
fn settled(path: &Path, meta: &Metadata, before: Option<(i64, i64)>) -> Option<Identity> {
    let identity = Identity::from_path(path, meta).ok()?;
    let last = identity.modified().max(identity.changed()?);
    (before.is_none_or(|before| last < before)).then_some(identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    /// Nothing that a test writes is older than this.
    const LONG_AGO: Option<(i64, i64)> = Some((0, 0));

    fn write(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    /// The state of one package at `root` whose answer named `sources`.
    fn package(root: &Path, sources: &[&str], before: Option<(i64, i64)>) -> Option<Stamps> {
        workspace(&answer(root, sources), before)
    }

    fn answer(root: &Path, sources: &[&str]) -> graph::Metadata {
        let sources = sources.iter().map(|source| root.join(source));
        let targets = sources.map(|path| json!({ "src_path": path, "name": "a", "kind": ["lib"] }));
        let answer = json!({
            "workspace_root": root,
            "workspace_members": ["a"],
            "workspace_default_members": ["a"],
            "packages": [{
                "id": "a",
                "name": "a",
                "version": "0.1.0",
                "manifest_path": root.join("Cargo.toml"),
                "dependencies": [],
                "targets": targets.collect::<Vec<_>>(),
            }],
        });
        serde_json::from_value(answer).unwrap()
    }

    #[test]
    fn a_root_that_is_a_package_still_shows_a_new_member_folder() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let manifest = "[package]\nname = 'a'\n[workspace]\nmembers = ['crates/*']\n";
        write(root, "Cargo.toml", manifest);
        write(root, "crates/b/Cargo.toml", "[package]\nname = 'b'\n");
        let before = package(root, &[], None).unwrap();
        assert_eq!(package(root, &[], None).unwrap(), before);
        write(root, "crates/c/Cargo.toml", "[package]\nname = 'c'\n");
        assert_ne!(package(root, &[], None).unwrap(), before);
    }

    #[test]
    fn a_file_that_cargo_makes_a_target_shows_and_any_other_file_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "Cargo.toml", "[package]\nname = 'a'\n");
        write(root, "src/lib.rs", "");
        let first = package(root, &["src/lib.rs"], None).unwrap();
        for plain in ["src/other.rs", "tests/data/input.rs", "tests/notes.md"] {
            write(root, plain, "");
            assert_eq!(
                package(root, &["src/lib.rs"], None).as_ref(),
                Some(&first),
                "{plain}"
            );
        }
        for target in [
            "build.rs",
            "src/main.rs",
            "src/bin/tool.rs",
            "src/bin/other/main.rs",
            "tests/it.rs",
            "tests/data/main.rs",
            "examples/show.rs",
            "benches/fast.rs",
        ] {
            write(root, target, "");
            assert_ne!(
                package(root, &["src/lib.rs"], None).unwrap(),
                first,
                "{target}"
            );
            fs::remove_file(root.join(target)).unwrap();
        }
        fs::remove_file(root.join("src/lib.rs")).unwrap();
        assert_eq!(
            package(root, &["src/lib.rs"], None),
            None,
            "a source is gone"
        );
    }

    #[test]
    fn what_is_newer_than_the_call_gives_no_proof_unless_the_answer_names_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "tests/it.rs", "");
        let folder = |sources: &[&str], before| {
            let sources: Vec<_> = sources.iter().map(|name| root.join(name)).collect();
            places(
                root,
                &sources.iter().map(PathBuf::as_path).collect(),
                before,
            )
        };
        assert!(folder(&["tests/it.rs"], LONG_AGO).is_some());
        assert!(folder(&[], LONG_AGO).is_none());
        assert!(folder(&[], None).is_some());

        write(root, "Cargo.toml", "[workspace]\nmembers = ['crates/*']\n");
        fs::create_dir(root.join("crates")).unwrap();
        assert!(stamp(&root.join("Cargo.toml"), LONG_AGO).is_none());
        let globs = |before| globs::member_folders(root, &root.join("Cargo.toml"), before);
        assert!(globs(LONG_AGO).is_none());
        assert!(globs(None).is_some());
    }

    #[test]
    fn a_manifest_above_shows_when_it_appears_because_it_can_be_the_workspace() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("group/member");
        write(&root, "Cargo.toml", "[package]\nname = 'a'\n");
        let alone = package(&root, &[], None).unwrap();
        write(dir.path(), "group/Cargo.toml", "[workspace]\n");
        assert_ne!(package(&root, &[], None).unwrap(), alone);
    }

    #[test]
    fn a_package_that_names_its_workspace_elsewhere_gives_no_proof() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "Cargo.toml", "[package]\nname = 'a'\n");
        let mut outside = answer(root, &[]);
        outside.workspace_members.clear();
        assert!(workspace(&outside, None).is_some());
        let elsewhere = "[package]\nname = 'a'\nworkspace = '../other'\n";
        write(root, "Cargo.toml", elsewhere);
        assert!(workspace(&outside, None).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_gives_no_proof_because_its_own_state_hides_an_edit_behind_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(root, "Cargo.toml", "[package]\nname = 'a'\n");
        write(root, "real.lock", "");
        assert!(package(root, &[], None).is_some());
        std::os::unix::fs::symlink("real.lock", root.join("Cargo.lock")).unwrap();
        assert_eq!(package(root, &[], None), None);
    }
}
