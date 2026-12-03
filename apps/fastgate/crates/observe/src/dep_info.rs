//! Cargo's Makefile records contain source paths even when a warm build opens no source file.

use crate::{Unkeyable, executable::open_regular};
use std::{
    collections::BTreeSet,
    io::Read,
    path::{Path, PathBuf},
};

const LIMIT: u64 = 8 * 1024 * 1024;

/// File inputs and environment variable names from a rustc dep-info sidecar.
#[derive(Default)]
pub struct RustcDepInfo {
    pub paths: BTreeSet<PathBuf>,
    /// Names only. The launch recipe must supply proof of the values for reuse.
    pub names: BTreeSet<String>,
}

pub(crate) fn for_artifact(path: &Path) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    let hash = name.rsplit_once('-')?.1;
    if hash.len() != 16 || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let parent = path.parent()?;
    let is_cargo =
        parent.ends_with("deps") || parent.ends_with("out") && parent.parent()?.ends_with(hash);
    is_cargo.then(|| path.with_extension("d"))
}

pub(crate) fn read(file: &Path, base: &Path) -> Result<RustcDepInfo, Unkeyable> {
    parse_file(&open_regular(file)?, base)
}

fn parse_file(file: &std::fs::File, base: &Path) -> Result<RustcDepInfo, Unkeyable> {
    let mut buf = String::new();
    file.take(LIMIT + 1)
        .read_to_string(&mut buf)
        .map_err(|_| fault())?;
    if buf.len() as u64 > LIMIT {
        return Err(fault());
    }
    parse(&buf, base).ok_or_else(fault)
}

/// The source paths in a rustc Make dep-info sidecar, relative to its Cargo workspace.
pub fn rustc_dep_info_paths(file: &Path, workspace: &Path) -> Result<BTreeSet<PathBuf>, Unkeyable> {
    read(file, workspace).map(|inputs| inputs.paths)
}

/// Parses a rustc Make dep-info sidecar from an opened, verified regular file.
pub fn rustc_dep_info_file(
    file: &std::fs::File,
    workspace: &Path,
) -> Result<RustcDepInfo, Unkeyable> {
    parse_file(file, workspace)
}

fn fault() -> Unkeyable {
    Unkeyable::UnsupportedOperation("cargo-dep-info".to_owned())
}

fn parse(text: &str, base: &Path) -> Option<RustcDepInfo> {
    let mut found = RustcDepInfo::default();
    let text = text.replace("\\\n", " ");
    for line in text.lines().map(str::trim).filter(|line| !line.is_empty()) {
        if let Some(detail) = line.strip_prefix("# env-dep:") {
            let name = detail.split('=').next()?;
            if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                return None;
            }
            found.names.insert(name.to_owned());
        } else if !line.starts_with('#') {
            let (_, inputs) = line.split_once(':')?;
            found
                .paths
                .extend(words(inputs)?.into_iter().map(|word| base.join(word)));
        }
    }
    (!found.paths.is_empty()).then_some(found)
}

fn words(text: &str) -> Option<Vec<String>> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut characters = text.chars();
    while let Some(c) = characters.next() {
        match c {
            '\\' => word.push(characters.next()?),
            '$' if characters.next()? == '$' => word.push('$'),
            '$' => return None,
            c if c.is_whitespace() => {
                if !word.is_empty() {
                    words.push(std::mem::take(&mut word));
                }
            }
            _ => word.push(c),
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    Some(words)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_sources_keep_escaped_paths_and_environment_names() {
        let inputs = parse(
            "prog: /src/a.rs two\\ words.rs\n\n/src/a.rs:\n# env-dep:PRIVATE_NAME=private value\n",
            Path::new("/workspace"),
        )
        .unwrap();
        assert_eq!(
            inputs.paths,
            BTreeSet::from([
                PathBuf::from("/src/a.rs"),
                PathBuf::from("/workspace/two words.rs"),
            ])
        );
        assert_eq!(inputs.names, BTreeSet::from(["PRIVATE_NAME".to_owned()]));
    }
}
