//! Find files that native discovery could select before launching any tool process.

use super::Paths;
use crate::tool::Discovery;
use crate::unit::Unit;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) fn candidates(
    unit: &Unit,
    root: &Path,
    paths: &Paths,
) -> Result<BTreeSet<String>, String> {
    let discovery = unit.tool.discovery();
    let mut pending = match discovery {
        Discovery::Lists(_) => vec![unit.cwd(root)],
        Discovery::ProjectFile => vec![root.to_path_buf()],
        Discovery::Walks => directory_operands(unit, root, paths)?,
        Discovery::GivenFiles => Vec::new(),
    };
    let mut files = BTreeSet::new();
    while let Some(dir) = pending.pop() {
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
                    .and_then(Path::to_str)
                    .ok_or("could not represent a native input candidate")?;
                if paths.includes(unit, relative) {
                    files.insert(relative.to_owned());
                }
            }
        }
    }
    Ok(files)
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

// TypeScript inventories JavaScript, TypeScript, and JSON source. Any other project file
// the compiler reports still needs a pre-launch record from Git or the config watch.
fn typescript_source(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|suffix| suffix.to_str()),
        Some("ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "json")
    )
}
