//! Find files that native discovery could select before launching any tool process.

use super::Paths;
use crate::tool::Discovery;
use crate::unit::Unit;
use std::path::Path;

pub(crate) fn candidates(unit: &Unit, root: &Path, paths: &Paths) -> Result<Vec<String>, String> {
    let discovery = unit.tool.discovery();
    let directory = match discovery {
        Discovery::Lists(_) => unit.cwd(root),
        Discovery::ProjectFile => root.to_path_buf(),
        _ => return Ok(Vec::new()),
    };
    let mut pending = vec![directory];
    let mut files = Vec::new();
    while let Some(dir) = pending.pop() {
        let entries = dir
            .read_dir()
            .map_err(|_| "could not inspect a native input directory")?;
        for entry in entries {
            let entry = entry.map_err(|_| "could not enumerate a native input directory")?;
            let name = entry.file_name();
            if name == ".git" || (discovery == Discovery::ProjectFile && name == "node_modules") {
                continue;
            }
            let path = entry.path();
            let kind = entry
                .file_type()
                .map_err(|_| "could not inspect a native input candidate")?;
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() {
                let relative = path
                    .strip_prefix(root)
                    .ok()
                    .and_then(Path::to_str)
                    .ok_or("could not represent a native input candidate")?;
                if paths.includes(unit, relative)
                    && (discovery != Discovery::ProjectFile || typescript_source(&path))
                {
                    files.push(relative.to_owned());
                }
            }
        }
    }
    Ok(files)
}

// TypeScript inventories JavaScript, TypeScript, and JSON source. Any other project file
// the compiler reports still needs a pre-launch record from Git or the config watch.
fn typescript_source(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|suffix| suffix.to_str()),
        Some("ts" | "tsx" | "mts" | "cts" | "js" | "jsx" | "mjs" | "cjs" | "json")
    )
}
