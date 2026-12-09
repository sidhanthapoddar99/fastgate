//! Find files that native discovery could select before launching any tool process.

use super::{Paths, snapshot::Snapshot};
use fastgate_workspace::check::Discovery;
use fastgate_workspace::check::Unit;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) fn candidates(
    unit: &Unit,
    root: &Path,
    paths: &Paths,
) -> Result<BTreeSet<String>, String> {
    if unit.tool == fastgate_workspace::check::Tool::Clippy {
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

pub(crate) fn typescript_candidates(root: &Path) -> Result<BTreeSet<String>, String> {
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
    let mut visited = BTreeSet::new();
    while let Some(dir) = pending.pop() {
        if !visited.insert(dir.clone()) {
            continue;
        }
        let entries = dir
            .read_dir()
            .map_err(|_| "could not inspect a native input directory")?;
        for entry in entries {
            let entry = entry.map_err(|_| "could not enumerate a native input directory")?;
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
                .map_err(|_| "could not inspect a native input candidate")?;
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() && eligible(discovery, &path) {
                let relative = path
                    .strip_prefix(root)
                    .ok()
                    .filter(|relative| relative.to_str().is_some())
                    .ok_or("could not represent a native input candidate")?;
                let relative = crate::finding::slashed(relative);
                if includes(&relative) {
                    files.insert(relative);
                }
            }
        }
    }
    Ok(())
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
            Some(entry) if entry.is_file() => {
                files.insert(crate::finding::slashed(relative));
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
pub(crate) fn final_view<'a>(
    root: &Path,
    names: impl IntoIterator<Item = &'a String>,
    mut members: impl FnMut() -> Result<BTreeSet<String>, String>,
) -> Result<(BTreeSet<String>, Snapshot), String> {
    let listed = members()?;
    let identities = Snapshot::take(root, names)?;
    if members()? != listed {
        return Err("native directory membership changed during input verification".into());
    }
    Ok((listed, identities))
}

fn eligible(discovery: Discovery, path: &Path) -> bool {
    match discovery {
        Discovery::ProjectFile => typescript_source(path),
        Discovery::Walks => path.extension().is_some_and(|x| x == "py" || x == "pyi"),
        _ => true,
    }
}

fn directory_operands(unit: &Unit, root: &Path, paths: &Paths) -> Result<Vec<PathBuf>, String> {
    let cwd = unit.cwd(root);
    let mut dirs = Vec::new();
    for word in &paths.given {
        let path = cwd.join(word);
        let info = path
            .symlink_metadata()
            .map_err(|_| "could not inspect a directory operand")?;
        if info.is_dir() {
            dirs.push(path);
        }
    }
    Ok(dirs)
}

/// Whether a path is a candidate for TypeScript's JavaScript, TypeScript or JSON inventory.
/// The compiler's report still determines which candidates it actually reads.
pub fn typescript_source(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|suffix| suffix.to_str()),
        Some("ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "json")
    )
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
