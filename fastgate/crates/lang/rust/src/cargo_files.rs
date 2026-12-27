//! What Cargo's own words and files mean, in one place for every reader of them: the kinds of a
//! library, the dependencies a manifest names, and the walk over the config files.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use toml::Value;

/// The folder that holds a config, and the name of Cargo's own folder in the home.
pub(crate) const CONFIG_FOLDER: &str = ".cargo";
/// The names of a config. When a folder holds both, Cargo reads the first.
pub(crate) const CONFIG_NAMES: [&str; 2] = ["config", "config.toml"];
/// How many configs may include each other in one chain.
const DEEPEST: usize = 32;

/// The kinds that Cargo gives a library target.
const LIBRARY_KINDS: [&str; 6] = ["lib", "rlib", "dylib", "cdylib", "staticlib", "proc-macro"];
/// The tables of a manifest that name dependencies, each also inside a platform's table.
const DEPENDENCY_TABLES: [&str; 3] = ["dependencies", "dev-dependencies", "build-dependencies"];

/// Whether `kind` is a library's.
pub(crate) fn library_kind(kind: &str) -> bool {
    LIBRARY_KINDS.contains(&kind)
}

/// Whether a target of these kinds is a library.
pub(crate) fn is_library(kinds: &[String]) -> bool {
    kinds.iter().any(|kind| library_kind(kind))
}

/// Cargo can run examples only for a library with at least one of these
/// crate types. An explicit doctest run overrides a disabled suite, but
/// cannot make a foreign library support doctests.
pub(crate) fn doctestable(kinds: &[String]) -> bool {
    kinds
        .iter()
        .any(|kind| matches!(kind.as_str(), "lib" | "rlib" | "proc-macro"))
}

/// Every dependency of a manifest, those of its platforms included, under the name its table gives
/// it.
pub(crate) fn dependencies(manifest: &Value) -> impl Iterator<Item = (&String, &Value)> {
    let platforms = manifest.get("target").and_then(Value::as_table);
    let platforms = platforms.into_iter().flat_map(|table| table.values());
    std::iter::once(manifest)
        .chain(platforms)
        .flat_map(|scope| DEPENDENCY_TABLES.iter().filter_map(|name| scope.get(name)))
        .filter_map(Value::as_table)
        .flatten()
}

/// Every package that the `[patch]` tables of a manifest or a config put in place of another, under
/// the name its table gives it.
pub(crate) fn patches(doc: &Value) -> impl Iterator<Item = (&String, &Value)> {
    let sources = doc.get("patch").and_then(Value::as_table);
    sources
        .into_iter()
        .flat_map(|sources| sources.values())
        .filter_map(Value::as_table)
        .flatten()
}

/// Each target selector and its runner, in one file before Cargo merges its settings.
pub(crate) fn runners(doc: &Value) -> impl Iterator<Item = (&String, &Value)> {
    doc.get("target")
        .and_then(Value::as_table)
        .into_iter()
        .flatten()
        .filter_map(|(key, table)| Some((key, table.get("runner")?)))
}

pub(crate) fn runner_words(value: &Value) -> Vec<&str> {
    match value.as_array() {
        Some(words) => words.iter().filter_map(Value::as_str).collect(),
        None => value
            .as_str()
            .map_or_else(Vec::new, |text| text.split_whitespace().collect()),
    }
}

/// The folder from which Cargo takes a relative path in `config`: the one that holds the config's
/// own folder.
pub(crate) fn config_base(config: &Path) -> Option<&Path> {
    config.parent().and_then(Path::parent)
}

/// Why the `include` of a config cannot be followed.
pub(crate) enum Fault {
    /// It is no list.
    List,
    /// An entry is neither a path nor a table.
    Entry,
    /// An entry's table names no path.
    Path,
    /// An entry names a file without `.toml`.
    Ending,
    /// A file that must be there is not.
    Missing,
}

/// One look at Cargo's configs: how it opens a file, what it takes from one, and its words for a
/// fault. The looks differ in how much they trust a path.
pub(crate) trait Look {
    /// The config at `path`, or `None` when there is none.
    fn open(&mut self, path: &Path) -> Result<Option<Value>, String>;

    /// The path of the file that a config in `folder` includes as `name`.
    fn included(&self, folder: &Path, name: &str) -> Result<PathBuf, String>;

    /// Whether the `optional` of an include in `config` lets its file be absent.
    fn optional(&self, config: &Path, value: &Value) -> Result<bool, String>;

    /// Takes one config, after those it includes, because its own values win over theirs.
    fn take(&mut self, config: &Path, doc: &Value) -> Result<(), String>;

    /// What to say of a fault, with the file it is in or, for a missing one, that file.
    fn fault(&self, path: &Path, fault: Fault) -> String;
}

/// Shows `look` every config that a Cargo in `cwd` reads, with Cargo's folder `home`. A later one
/// wins over an earlier one: the home's come first, then those from the top folder down to `cwd`.
pub(crate) fn walk_configs(
    cwd: &Path,
    home: Option<&Path>,
    look: &mut impl Look,
) -> Result<(), String> {
    let mut folders: Vec<_> = cwd.ancestors().map(|it| it.join(CONFIG_FOLDER)).collect();
    folders.extend(home.map(Path::to_owned));
    for folder in folders.iter().rev() {
        for name in CONFIG_NAMES {
            let path = folder.join(name);
            if let Some(doc) = look.open(&path)? {
                follow(&path, &doc, &mut BTreeSet::new(), look)?;
                break;
            }
        }
    }
    Ok(())
}

/// Shows `look` the configs that the one at `path` includes, then that one. `open` holds those that
/// led here.
fn follow<L: Look>(
    path: &Path,
    doc: &Value,
    open: &mut BTreeSet<PathBuf>,
    look: &mut L,
) -> Result<(), String> {
    let endless = || {
        format!(
            "Cargo config includes a cycle or too many ancestors at {}",
            path.display()
        )
    };
    if open.len() >= DEEPEST {
        return Err(endless());
    }
    if let Some(items) = doc.get("include") {
        // A link gives a file a second name, so only the resolved one shows a cycle.
        let real = fastgate_base::path::canonical(path).unwrap_or_else(|_| path.to_owned());
        if !open.insert(real.clone()) {
            return Err(endless());
        }
        let items = items
            .as_array()
            .ok_or_else(|| look.fault(path, Fault::List))?;
        for item in items {
            include(path, item, open, look)?;
        }
        open.remove(&real);
    }
    look.take(path, doc)
}

/// Follows one entry of the `include` in `config`.
fn include<L: Look>(
    config: &Path,
    item: &Value,
    open: &mut BTreeSet<PathBuf>,
    look: &mut L,
) -> Result<(), String> {
    let name = included_name(item).map_err(|fault| look.fault(config, fault))?;
    let optional = match item.get("optional") {
        Some(value) => look.optional(config, value)?,
        None => false,
    };
    let folder = config.parent().unwrap_or(Path::new("."));
    let path = look.included(folder, name)?;
    match look.open(&path)? {
        Some(doc) => follow(&path, &doc, open, look),
        None if optional => Ok(()),
        None => Err(look.fault(&path, Fault::Missing)),
    }
}

fn included_name(item: &Value) -> Result<&str, Fault> {
    let name = match item {
        Value::String(name) => Some(name.as_str()),
        Value::Table(table) => table.get("path").and_then(Value::as_str),
        _ => return Err(Fault::Entry),
    };
    let name = name.ok_or(Fault::Path)?;
    name.ends_with(".toml").then_some(name).ok_or(Fault::Ending)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_table_that_names_a_dependency_or_a_patch_counts() {
        let manifest: Value = toml::from_str(
            "[dependencies]\na = '1'\n[dev-dependencies]\nb = '1'\n[build-dependencies]\nc = '1'\n\
             [target.'cfg(unix)'.dependencies]\nd = '1'\n[features]\ne = []\n\
             [patch.crates-io]\npath = { path = 'x' }\n[patch.other]\nf = { path = 'y' }\n",
        )
        .unwrap();
        let mut named: Vec<_> = dependencies(&manifest).map(|(name, _)| name).collect();
        named.sort();
        assert_eq!(named, ["a", "b", "c", "d"]);
        let mut patched: Vec<_> = patches(&manifest).map(|(name, _)| name).collect();
        patched.sort();
        assert_eq!(patched, ["f", "path"]);
    }
}
