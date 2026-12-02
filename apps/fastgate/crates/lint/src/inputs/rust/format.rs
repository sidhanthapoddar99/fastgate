//! rustfmt resolves configuration independently for each source operand.

use super::{document, packages, regular};
use crate::Unit;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

pub(crate) fn format_sources<'a>(
    unit: &Unit,
    files: &'a [String],
) -> Result<impl Iterator<Item = &'a str>, String> {
    let entries = crate::inputs::entries(unit, unit.tool.discovery())?;
    Ok(files.iter().map(String::as_str).filter(move |file| {
        file.ends_with(".rs") && entries.iter().any(|entry| entry.matches(unit, file))
    }))
}

pub(crate) fn format_configs(
    root: &Path,
    source: &Path,
) -> Result<(BTreeSet<PathBuf>, Option<PathBuf>), String> {
    let mut watched = BTreeSet::new();
    let effective = rustfmt_config(source, &mut watched)?;
    let nearest = manifest(root, source)?;
    for dir in source
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
    {
        let path = dir.join("Cargo.toml");
        watched.insert(path.clone());
        if nearest.as_ref() == Some(&path) {
            break;
        }
    }
    if let Some(path) = nearest {
        if let Some(workspace) = packages::workspace(root, &path, &mut watched)? {
            watched.insert(workspace);
        }
        watched.insert(path);
    }
    Ok((watched, effective))
}

pub(crate) fn manifest(root: &Path, source: &Path) -> Result<Option<PathBuf>, String> {
    for dir in source
        .ancestors()
        .skip(1)
        .take_while(|dir| dir.starts_with(root))
    {
        let candidate = dir.join("Cargo.toml");
        if regular(&candidate)? {
            return Ok(Some(candidate));
        }
    }
    Ok(None)
}

fn rustfmt_config(
    source: &Path,
    watched: &mut BTreeSet<PathBuf>,
) -> Result<Option<PathBuf>, String> {
    let home = std::env::home_dir().filter(|path| path.is_absolute());
    let config = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home.as_ref().map(|path| path.join(".config")));
    let config = config.map(|path| path.join("rustfmt"));
    let directories = source
        .ancestors()
        .skip(1)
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
