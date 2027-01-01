//! The folders of the packages that hold the run's changed files. Their cases start first, because
//! an edit most often breaks its own package's tests. This only orders: every case still runs.

use crate::metadata::runner::Metadata;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The folder of the workspace member that holds each of the `changed` files, which are relative
/// to `root`: the deepest member folder above the file, so a package inside another one's folder
/// takes its own files. A file in no member's folder names none, and a run over no change none.
pub(in crate::runner) fn folders(
    root: &Path,
    changed: &[String],
    metadata: &Metadata,
) -> BTreeSet<PathBuf> {
    if changed.is_empty() {
        return BTreeSet::new();
    }
    // Cargo names package folders by their real path, so the changed files are placed under the
    // real path of the project's folder too.
    let root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_owned());
    let members: Vec<&Path> = metadata
        .packages
        .iter()
        .filter(|package| metadata.workspace_members.contains(&package.id))
        .filter_map(|package| package.manifest_path.parent())
        .collect();
    let held = changed
        .iter()
        .filter_map(|file| holder(&members, &root.join(file)));
    held.map(Path::to_owned).collect()
}

fn holder<'m>(members: &[&'m Path], file: &Path) -> Option<&'m Path> {
    members
        .iter()
        .copied()
        .filter(|folder| file.starts_with(folder))
        .max_by_key(|folder| folder.components().count())
}

#[cfg(test)]
mod tests {
    use super::{folders, holder};
    use crate::metadata::runner::Metadata;
    use std::collections::BTreeSet;
    use std::path::Path;

    /// A workspace whose members are `a` and `a/inner`, with `dep` a package that is no member.
    fn workspace(root: &Path) -> Metadata {
        let package = |name: &str, folder: &str| {
            let manifest = root.join(folder).join("Cargo.toml");
            serde_json::json!({
                "id": name, "name": name, "version": "0.1.0",
                "manifest_path": manifest, "targets": [],
            })
        };
        serde_json::from_value(serde_json::json!({
            "packages": [package("a", "a"), package("inner", "a/inner"), package("dep", "dep")],
            "workspace_members": ["a", "inner"],
            "workspace_default_members": ["a", "inner"],
            "workspace_root": root,
            "target_directory": root.join("target"),
        }))
        .expect("metadata")
    }

    #[test]
    fn the_edited_members_are_those_that_hold_a_changed_file() {
        let dir = tempfile::tempdir().expect("folder");
        let root = dir.path().canonicalize().expect("real path");
        let metadata = workspace(&root);
        let changed = |files: &[&str]| {
            let files: Vec<String> = files.iter().map(|file| (*file).to_owned()).collect();
            folders(&root, &files, &metadata)
        };
        assert_eq!(changed(&[]), BTreeSet::new());
        assert_eq!(
            changed(&["a/inner/src/lib.rs"]),
            BTreeSet::from([root.join("a/inner")])
        );
        let both = BTreeSet::from([root.join("a"), root.join("a/inner")]);
        assert_eq!(changed(&["a/src/lib.rs", "a/inner/tests/it.rs"]), both);
        assert_eq!(changed(&["dep/src/lib.rs", "README.md"]), BTreeSet::new());
    }

    #[test]
    fn a_file_belongs_to_the_deepest_member_folder_above_it() {
        let members = [
            Path::new("/w"),
            Path::new("/w/crates/a"),
            Path::new("/w/crates/a/inner"),
        ];
        let at = |file: &str| holder(&members, Path::new(file));
        assert_eq!(at("/w/crates/a/src/lib.rs"), Some(Path::new("/w/crates/a")));
        assert_eq!(
            at("/w/crates/a/inner/src/lib.rs"),
            Some(Path::new("/w/crates/a/inner"))
        );
        assert_eq!(at("/w/docs/x.md"), Some(Path::new("/w")));
        assert_eq!(at("/elsewhere/x.rs"), None);
        assert_eq!(at("/w/crates/ab/src/lib.rs"), Some(Path::new("/w")));
    }
}
