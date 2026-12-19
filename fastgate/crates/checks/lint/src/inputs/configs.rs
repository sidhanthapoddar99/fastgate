//! Config files to watch for edits during a check, including known names and inherited settings.

use crate::tools::{self, chains};
use fastgate_workspace::check::{Tool, Unit};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The candidates for `unit` over `files`, project-root paths of the files it checks.
pub fn resolve(unit: &Unit, root: &Path, files: &[String]) -> Result<BTreeSet<String>, String> {
    if let Some(language) = crate::language::of(unit.tool) {
        return language.configs(unit, root, files);
    }
    let mut watched = BTreeSet::new();
    // mypy takes one config, the nearest from its working folder up, and none beside a source.
    let files = match unit.tool {
        Tool::Mypy => &[],
        _ => files,
    };
    let dirs = folders(root, &unit.cwd(root), files);
    let names = tools::config_names(unit.tool);
    let defaults = dirs
        .iter()
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)));
    let project = unit
        .project_file
        .as_ref()
        .map(|file| unit.cwd(root).join(file));
    let candidates = defaults
        .chain(tools::tool_configs(unit, root))
        .chain(tools::named_configs(unit, root, &dirs))
        .chain(project.iter().cloned());
    for path in candidates {
        let candidate = shown(root, &path);
        let mut chain = chains::Chain::default();
        let complete = chains::extended(
            unit.tool,
            &path,
            project.as_ref() == Some(&path),
            &mut chain,
        );
        let names = chain
            .used
            .iter()
            .chain(&chain.missing)
            .chain(&chain.manifests)
            .map(|path| shown(root, path));
        if let Err(why) = complete {
            let known: Vec<_> = std::iter::once(candidate.clone()).chain(names).collect();
            super::snapshot::check_configs(root, &known)?;
            let place = chain.at.as_ref().map(|path| shown(root, path));
            let place = place.filter(|place| *place != candidate);
            let place = place.map_or_else(String::new, |place| format!("`{place}`: "));
            return Err(format!(
                "the config watch is incomplete for `{candidate}`: {place}{why}"
            ));
        }
        watched.insert(candidate);
        watched.extend(names);
    }
    Ok(watched)
}

/// Every folder from each file's own up to the filesystem root, and from the tool's folder up.
fn folders(root: &Path, cwd: &Path, files: &[String]) -> BTreeSet<PathBuf> {
    let mut out = BTreeSet::new();
    let starts = files
        .iter()
        .filter_map(|f| root.join(f).parent().map(Path::to_path_buf));
    for start in starts.chain([cwd.to_path_buf()]) {
        for dir in start.ancestors() {
            if !out.insert(dir.to_path_buf()) {
                break;
            }
        }
    }
    out
}

/// A path relative to the project root when it is inside it, written with `/` as Git writes a
/// changed path, so the two compare; else the absolute path as the platform writes it.
pub fn shown(root: &Path, path: &Path) -> String {
    match path.strip_prefix(root) {
        Ok(relative) => fastgate_diag::findings::finding::slashed(relative),
        Err(_) => path
            .components()
            .collect::<PathBuf>()
            .to_string_lossy()
            .into_owned(),
    }
}
