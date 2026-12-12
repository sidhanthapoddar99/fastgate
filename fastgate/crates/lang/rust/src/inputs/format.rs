//! rustfmt resolves configuration independently for each source operand.

use super::{document, packages, regular};
use fastgate_workspace::check::Unit;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) fn format_sources<'a>(
    unit: &Unit,
    files: &'a [String],
) -> Result<impl Iterator<Item = &'a str>, String> {
    let entries = fastgate_workspace::check::paths::entries(unit)?;
    Ok(files.iter().map(String::as_str).filter(move |file| {
        file.ends_with(".rs") && entries.iter().any(|entry| entry.matches(unit, file))
    }))
}

/// Config discovery starts at the source directory. The watch needs each such
/// directory once and can share workspace discovery between files in the same package.
pub(super) fn watch(
    unit: &Unit,
    root: &Path,
    files: &[String],
    watched: &mut BTreeSet<PathBuf>,
) -> Result<(), String> {
    let folders: BTreeSet<_> = format_sources(unit, files)?
        .filter_map(|file| root.join(file).parent().map(Path::to_path_buf))
        .collect();
    let mut manifests = BTreeSet::new();
    for folder in folders {
        watch_folder(root, &folder, watched, &mut manifests)?;
    }
    Ok(())
}

pub(crate) fn format_configs(
    root: &Path,
    source: &Path,
) -> Result<(BTreeSet<PathBuf>, Option<PathBuf>), String> {
    let mut watched = BTreeSet::new();
    let Some(folder) = source.parent() else {
        return Ok((watched, None));
    };
    let effective = watch_folder(root, folder, &mut watched, &mut BTreeSet::new())?;
    Ok((watched, effective))
}

fn watch_folder(
    root: &Path,
    folder: &Path,
    watched: &mut BTreeSet<PathBuf>,
    manifests: &mut BTreeSet<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    let effective = rustfmt_config(folder, watched)?;
    let nearest = find_manifest(root, folder, |path| {
        watched.insert(path.to_owned());
    })?;
    if let Some(path) = nearest
        && manifests.insert(path.clone())
        && let Some(workspace) = packages::workspace(root, &path, watched)?
    {
        watched.insert(workspace);
    }
    Ok(effective)
}

pub(crate) fn manifest(root: &Path, source: &Path) -> Result<Option<PathBuf>, String> {
    source
        .parent()
        .map_or(Ok(None), |dir| find_manifest(root, dir, |_| {}))
}

fn find_manifest(
    root: &Path,
    folder: &Path,
    mut consulted: impl FnMut(&Path),
) -> Result<Option<PathBuf>, String> {
    for dir in folder.ancestors().take_while(|dir| dir.starts_with(root)) {
        let candidate = dir.join("Cargo.toml");
        consulted(&candidate);
        if regular(&candidate)? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

fn rustfmt_config(
    folder: &Path,
    watched: &mut BTreeSet<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    let home = std::env::home_dir().filter(|path| path.is_absolute());
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home.as_ref().map(|path| path.join(".config")));
    let config = config.map(|path| path.join("rustfmt"));
    let directories = folder
        .ancestors()
        .chain(home.as_deref())
        .chain(config.as_deref());
    for folder in directories {
        for name in [".rustfmt.toml", "rustfmt.toml"] {
            let config = folder.join(name);
            watched.insert(config.clone());
            if regular(&config)? {
                return Ok(Some(config));
            }
        }
    }
    Ok(None)
}

pub(crate) fn has_edition(config: &Path) -> Result<bool, String> {
    Ok(document(config)?.is_some_and(|doc| doc.get("edition").is_some()))
}
