//! Find files that native discovery could select before launching any tool process.

use super::{Paths, snapshot::Snapshot};
use fastgate_diag::findings::finding::slashed;
use fastgate_workspace::check::Discovery;
use fastgate_workspace::check::Unit;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) fn candidates(
    unit: &Unit,
    root: &Path,
    paths: &Paths,
) -> Result<BTreeSet<String>, String> {
    if crate::run::whole_inputs_known(unit.tool) {
        return Ok(BTreeSet::new());
    }
    let discovery = unit.tool.discovery();
    let mut files = BTreeSet::new();
    let pending = match discovery {
        Discovery::Lists(_) => listing_inputs(unit, root, paths, &mut files)?,
        Discovery::ProjectFile => vec![root.to_path_buf()],
        Discovery::Walks => directory_operands(unit, root, paths)?,
        Discovery::GivenFiles => Vec::new(),
    };
    walk(discovery, root, pending, &mut files, |path| {
        paths.includes(unit, path)
    })?;
    Ok(files)
}

/// Every file a walk of the whole checkout finds, which units of a tool that share one walk
/// take as their candidates.
pub(crate) fn project_candidates(root: &Path) -> Result<BTreeSet<String>, String> {
    let mut files = BTreeSet::new();
    walk(
        Discovery::ProjectFile,
        root,
        vec![root.to_path_buf()],
        &mut files,
        |_| true,
    )?;
    Ok(files)
}

fn walk(
    discovery: Discovery,
    root: &Path,
    mut pending: Vec<PathBuf>,
    files: &mut BTreeSet<String>,
    includes: impl Fn(&str) -> bool,
) -> Result<(), String> {
    let given = pending.clone();
    let mut visited = BTreeSet::new();
    while let Some(dir) = pending.pop() {
        if !visited.insert(dir.clone()) {
            continue;
        }
        let entries = match dir.read_dir() {
            // No tool of this user reads what lies in it. One that the unit names must open.
            Err(why) if fastgate_base::fs::file::shut(&dir, &why) && !given.contains(&dir) => {
                continue;
            }
            entries => entries
                .map_err(|why| unread("inspect a native input directory", root, &dir, &why))?,
        };
        for entry in entries {
            let entry = entry
                .map_err(|why| unread("enumerate a native input directory", root, &dir, &why))?;
            let name = entry.file_name();
            if name == ".git"
                || (discovery == Discovery::ProjectFile && name == "node_modules")
                || (discovery == Discovery::Walks
                    && (name.as_encoded_bytes().starts_with(b".")
                        || name == "__pycache__"
                        || name == "node_modules"))
            {
                continue;
            }
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|why| unread("inspect a native input candidate", root, &path, &why))?;
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() && crate::tools::walk_source(discovery, &path) {
                let relative = path
                    .strip_prefix(root)
                    .ok()
                    .filter(|relative| relative.to_str().is_some())
                    .ok_or_else(|| {
                        let shown = path.display();
                        format!("could not represent the native input candidate `{shown}`")
                    })?;
                let relative = slashed(relative);
                if includes(&relative) {
                    files.insert(relative);
                }
            }
        }
    }
    Ok(())
}

/// What could not be done at `path`, and why.
fn unread(what: &str, root: &Path, path: &Path, why: &std::io::Error) -> String {
    let shown = path.strip_prefix(root).unwrap_or(path);
    let shown = if shown.as_os_str().is_empty() {
        path
    } else {
        shown
    };
    format!("could not {what}: `{}`: {why}", shown.display())
}

fn listing_inputs(
    unit: &Unit,
    root: &Path,
    paths: &Paths,
    files: &mut BTreeSet<String>,
) -> Result<Vec<PathBuf>, String> {
    let cwd = unit.cwd(root);
    let mut dirs = Vec::new();
    for operand in paths.listing_operands() {
        let absolute = cwd.join(&operand);
        let relative = absolute
            .strip_prefix(root)
            .map_err(|_| "a native operand leaves the project")?;
        if relative.as_os_str().is_empty() {
            dirs.push(root.to_path_buf());
            continue;
        }
        let entry = fastgate_base::fs::inspect::metadata(root, relative)
            .map_err(|_| "could not verify a native operand")?;
        match entry {
            Some(entry) if entry.is_dir() => dirs.push(absolute),
            Some(entry) if entry.is_file() || paths.links.contains(&slashed(relative)) => {
                files.insert(slashed(relative));
            }
            _ => {
                return Err(
                    "a native operand is missing or is not a regular file or directory".into(),
                );
            }
        }
    }
    Ok(dirs)
}

/// Read file identities between two matching views of the native directory members.
#[cfg(test)]
pub(crate) fn final_view<'a>(
    root: &Path,
    names: impl IntoIterator<Item = &'a String>,
    members: impl FnMut() -> Result<BTreeSet<String>, String>,
) -> Result<(BTreeSet<String>, Snapshot), String> {
    final_view_ignoring(root, names, members, |_| false)
}

/// Read file identities between two views of the native directory members, ignoring diffs for
/// paths where `ignore` returns true.
pub(crate) fn final_view_ignoring<'a>(
    root: &Path,
    names: impl IntoIterator<Item = &'a String>,
    mut members: impl FnMut() -> Result<BTreeSet<String>, String>,
    ignore: impl Fn(&str) -> bool,
) -> Result<(BTreeSet<String>, Snapshot), String> {
    let listed = members()?;
    let identities = Snapshot::take(root, names)?;
    let again = members()?;
    if again != listed && !crate::run::loose::same_non_loose_sets(&listed, &again, &ignore, &ignore)
    {
        return Err("native directory membership changed during input verification".into());
    }
    Ok((listed, identities))
}

fn directory_operands(unit: &Unit, root: &Path, paths: &Paths) -> Result<Vec<PathBuf>, String> {
    let cwd = unit.cwd(root);
    let mut dirs = Vec::new();
    for word in &paths.given {
        let path = cwd.join(word);
        let info = path
            .symlink_metadata()
            .map_err(|why| unread("inspect a directory operand", root, &path, &why))?;
        if info.is_dir() {
            dirs.push(path);
        }
    }
    Ok(dirs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn final_identity_is_read_after_the_listing_and_membership_is_then_confirmed() {
        let temp = tempfile::tempdir().expect("fixture");
        let root = temp.path();
        let file = root.join("a.py");
        std::fs::write(&file, "before").expect("before file");
        let names = ["a.py".to_owned()];
        let before = Snapshot::take(root, &names).expect("before identity");
        let (members, after) = final_view(root, &names, || {
            std::fs::write(&file, "changed when listed").expect("edit during listing");
            Ok(names.iter().cloned().collect())
        })
        .expect("the member's name is stable");
        assert!(members.contains("a.py"));
        assert_eq!(after.changed_since(&before), ["a.py"]);

        let mut views = [members, BTreeSet::new()].into_iter();
        let error = final_view(root, &names, || Ok(views.next().expect("two listings")))
            .expect_err("a member disappeared during verification");
        assert_eq!(
            error,
            "native directory membership changed during input verification"
        );
    }
}

#[cfg(all(test, unix))]
mod shut_folder_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode(folder: &Path, bits: u32) {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(bits)).expect("mode");
    }

    #[test]
    fn a_folder_that_this_user_may_not_open_is_passed_by_unless_the_unit_names_it() {
        let temp = tempfile::tempdir().expect("fixture");
        let root = temp.path();
        let shut = root.join("data/db");
        std::fs::create_dir_all(&shut).expect("folder");
        std::fs::write(shut.join("b.ts"), "").expect("shut file");
        std::fs::write(root.join("a.ts"), "").expect("open file");
        mode(&shut, 0o000);
        if shut.read_dir().is_ok() {
            // This user reads through the closed mode, so no lookup there can fail.
            return mode(&shut, 0o700);
        }
        let found = project_candidates(root);
        let mut files = BTreeSet::new();
        let named = walk(
            Discovery::Walks,
            root,
            vec![shut.clone()],
            &mut files,
            |_| true,
        );
        // It lists nothing, but it lets a file through whose name is known.
        mode(&shut, 0o100);
        let entered = project_candidates(root);
        mode(&shut, 0o700);
        assert_eq!(found, Ok(BTreeSet::from(["a.ts".to_owned()])));
        for refused in [named, entered.map(drop)] {
            let why = refused.expect_err("a folder that could hold inputs");
            assert!(why.contains("`data/db`"), "{why}");
        }
        assert!(
            project_candidates(root)
                .expect("open")
                .contains("data/db/b.ts")
        );
    }
}
