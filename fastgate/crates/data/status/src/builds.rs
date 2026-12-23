//! The disk a checkout's builds hold: every worktree of the repositories in view, its build
//! folders, and the blocks each folder allocates. `doctor` and the status views read it.

use crate::doc::{Builds, WorktreeBuild};
use fastgate_base::fs::size::allocated;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

/// Every worktree of the repositories that hold `roots`, each repository listed once. A root git
/// cannot read stands for itself.
pub fn worktrees(roots: BTreeSet<PathBuf>) -> BTreeSet<PathBuf> {
    discover(roots.iter()).0
}

/// Associate each discovered checkout with the first observed root of its repository.
fn discover<'a>(
    roots: impl Iterator<Item = &'a PathBuf>,
) -> (BTreeSet<PathBuf>, BTreeMap<PathBuf, &'a PathBuf>) {
    let mut groups = BTreeMap::new();
    let mut result = BTreeSet::new();
    for root in roots {
        if let Ok(repo) = fastgate_workspace::git::Repo::open(root)
            && let Ok(common) = repo.common_dir()
        {
            if let std::collections::btree_map::Entry::Vacant(entry) = groups.entry(common) {
                entry.insert(root);
                result.extend(repo.worktrees().unwrap_or_else(|_| vec![root.clone()]));
            }
        } else {
            result.insert(root.clone());
        }
    }
    (result, groups)
}

/// The build folders a checkout holds: `target` at its root and under each app.
pub fn build_folders(root: &Path) -> Vec<PathBuf> {
    let mut paths = vec![root.join("target")];
    if let Ok(apps) = fs::read_dir(root.join("apps")) {
        paths.extend(
            apps.flatten()
                .filter(|app| app.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|app| app.path().join("target")),
        );
    }
    paths.retain(|path| path.symlink_metadata().is_ok_and(|meta| meta.is_dir()));
    paths
}

/// Measures the build folders of every worktree of the repositories in `roots`, each named by the
/// project whose run named it. A worktree with a folder that cannot be measured has no size, and
/// the folder is listed, so a partial sum never reads as the whole.
pub fn measure(roots: &BTreeMap<PathBuf, String>, now_ms: u64) -> Builds {
    let mut builds = Builds {
        worktrees: Vec::new(),
        bytes: 0,
        unknown: Vec::new(),
        measured_at_ms: now_ms,
    };
    let (worktrees, groups) = discover(roots.keys());
    for worktree in worktrees {
        if !worktree.symlink_metadata().is_ok_and(|m| m.is_dir()) {
            continue;
        }
        let mut bytes = Some(0u64);
        for folder in build_folders(&worktree) {
            match allocated(&folder) {
                Ok(n) => bytes = bytes.map(|b| b.saturating_add(n)),
                Err(error) => {
                    builds
                        .unknown
                        .push(format!("{}: {error}", folder.display()));
                    bytes = None;
                }
            }
        }
        builds.bytes = builds.bytes.saturating_add(bytes.unwrap_or(0));
        let project = roots.get(&worktree).or_else(|| {
            let repo = fastgate_workspace::git::Repo::open(&worktree).ok()?;
            let observed = groups.get(&repo.common_dir().ok()?)?;
            roots.get(*observed)
        });
        builds.worktrees.push(WorktreeBuild {
            project: project.cloned(),
            worktree,
            bytes,
        });
    }
    builds.worktrees.sort_by(|a, b| {
        b.bytes
            .cmp(&a.bytes)
            .then_with(|| a.worktree.cmp(&b.worktree))
    });
    builds
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn an_unreadable_build_folder_is_listed_not_counted_as_empty() {
        let temp = tempfile::tempdir().expect("fixture");
        let worktree = temp.path().join("w");
        let target = worktree.join("target");
        fs::create_dir_all(target.join("locked")).expect("build folder");
        fs::write(target.join("locked/file"), [1; 4096]).expect("a build file");
        let mut perms = fs::metadata(target.join("locked"))
            .expect("meta")
            .permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o000);
        fs::set_permissions(target.join("locked"), perms.clone()).expect("lock it");
        // Root reads any folder, so the denial this test needs cannot happen there.
        let denied = fs::read_dir(target.join("locked")).is_err();
        let roots = BTreeMap::from([(worktree.clone(), "p".to_owned())]);
        let builds = measure(&roots, 1);
        std::os::unix::fs::PermissionsExt::set_mode(&mut perms, 0o755);
        fs::set_permissions(target.join("locked"), perms).expect("unlock it");
        if !denied {
            return;
        }
        assert_eq!(builds.unknown.len(), 1, "{builds:?}");
        assert_eq!(builds.worktrees[0].project.as_deref(), Some("p"));
        assert_eq!(builds.worktrees[0].bytes, None, "a partial sum is no size");
    }
}
