//! The folders a workspace's member globs could pick, so a kept `cargo metadata` answer is asked
//! again as soon as one appears or goes.

use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// The folders that each glob in `[workspace] members` could pick, by pattern. An empty map means
/// no member is a glob. `None` means a pattern leaves its path components, as `**` and `..` do, a
/// folder could not be read, or one that a glob lists changed at or after `before`, so the answer
/// may not be kept.
///
/// A wildcard component stands for every folder beside it. Cargo's own matching picks some of
/// them, and it fails on one without a manifest, so each of them counts. `exclude` only takes
/// picked folders away, and its text is part of the manifest, so it needs no look here.
pub(super) fn member_folders(
    root: &Path,
    manifest: &Path,
    before: Option<(i64, i64)>,
) -> Option<BTreeMap<String, Value>> {
    let doc = crate::inputs::document(manifest).ok()??;
    let Some(members) = doc.get("workspace").and_then(|found| found.get("members")) else {
        return Some(BTreeMap::new());
    };
    let mut folders = BTreeMap::new();
    for member in members.as_array()? {
        let pattern = member.as_str()?;
        if is_glob(pattern) {
            folders.insert(pattern.to_owned(), json!(expand(root, pattern, before)?));
        }
    }
    Some(folders)
}

fn is_glob(text: &str) -> bool {
    text.contains(['*', '?', '['])
}

fn expand(root: &Path, pattern: &str, before: Option<(i64, i64)>) -> Option<BTreeSet<String>> {
    if pattern.starts_with('/') || pattern.contains("**") || pattern.contains('\\') {
        return None;
    }
    let mut folders = vec![PathBuf::new()];
    for part in pattern.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            part if is_glob(part) => folders = beside(root, &folders, before)?,
            part => folders.iter_mut().for_each(|folder| folder.push(part)),
        }
    }
    folders
        .into_iter()
        .filter(|folder| root.join(folder).is_dir())
        .map(|folder| folder.into_os_string().into_string().ok())
        .collect()
}

/// Every folder directly inside `folders`, links to folders included.
fn beside(root: &Path, folders: &[PathBuf], before: Option<(i64, i64)>) -> Option<Vec<PathBuf>> {
    let mut found = Vec::new();
    for folder in folders {
        let path = root.join(folder);
        let entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(why) if why.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return None,
        };
        // A folder's own times show when an entry of it came or went.
        super::settled(&path, &std::fs::metadata(&path).ok()?, before)?;
        for entry in entries {
            let entry = entry.ok()?;
            if entry.path().is_dir() {
                found.push(folder.join(entry.file_name()));
            }
        }
    }
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn folders(root: &Path, workspace: &str) -> Option<BTreeMap<String, Value>> {
        let manifest = root.join("Cargo.toml");
        fs::write(&manifest, format!("[workspace]\n{workspace}\n")).unwrap();
        member_folders(root, &manifest, None)
    }

    fn package(root: &Path, folder: &str) {
        fs::create_dir_all(root.join(folder)).unwrap();
        fs::write(root.join(folder).join("Cargo.toml"), "[package]\n").unwrap();
    }

    #[test]
    fn a_new_folder_beside_the_members_shows_and_any_other_folder_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        package(root, "crates/a");
        package(root, "crates/b");
        let globs = "members = ['crates/*', 'tools/x']\nexclude = ['target', 'crates/b']";
        let first = folders(root, globs).unwrap();
        assert_eq!(
            first,
            BTreeMap::from([("crates/*".to_owned(), json!(["crates/a", "crates/b"]))])
        );

        fs::create_dir_all(root.join("target")).unwrap();
        fs::write(root.join("crates/notes.md"), "").unwrap();
        assert_eq!(folders(root, globs).unwrap(), first);
        for (folder, manifest) in [("crates/c", true), ("crates/empty", false)] {
            fs::create_dir_all(root.join(folder)).unwrap();
            if manifest {
                package(root, folder);
            }
            assert_ne!(folders(root, globs).unwrap(), first, "{folder}");
            fs::remove_dir_all(root.join(folder)).unwrap();
            assert_eq!(folders(root, globs).unwrap(), first, "{folder}");
        }
    }

    #[test]
    fn a_wildcard_inside_the_path_and_a_class_cover_every_folder_beside_them() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        package(root, "apps/one/core");
        package(root, "apps/two/core");
        package(root, "x/^odd");
        let found = folders(root, "members = ['apps/*/core/', './x/[^a]*']").unwrap();
        assert_eq!(
            found["apps/*/core/"],
            json!(["apps/one/core", "apps/two/core"])
        );
        assert_eq!(found["./x/[^a]*"], json!(["x/^odd"]));
    }

    #[test]
    fn plain_members_need_no_folders_and_wider_patterns_are_not_shared() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(folders(root, "members = ['a', 'b']"), Some(BTreeMap::new()));
        assert_eq!(folders(root, ""), Some(BTreeMap::new()));
        for wide in ["crates/**", "../other/*", "/abs/*", "crates\\\\*"] {
            let found = folders(root, &format!("members = [\"{wide}\"]"));
            assert_eq!(found, None, "{wide}");
        }
    }
}
