//! The Cargo packages that a check covers, by name. The old form named many of them by a folder,
//! and the new one names them for the tool.

use crate::config::form::facts::{Facts, Globs};
use crate::config::keys::target::{Runner, TargetDef};
use crate::config::migrate::form::plan::cover::folder;
use std::collections::BTreeSet;

/// The package in a word for Cargo.
pub(super) fn named(word: &str) -> Option<&str> {
    word.strip_prefix("--package=")
}

/// The packages of a Rust check: the ones that it names, else all of its folder.
pub(super) fn of(def: &TargetDef, tree: &Facts<'_>) -> BTreeSet<String> {
    if !matches!(def.runner, Runner::Rust | Runner::Clippy | Runner::Rustfmt) {
        return BTreeSet::new();
    }
    let words = def.args.iter().filter_map(|word| named(&word.value));
    let names = def.packages.iter().map(|package| package.value.as_str());
    let names: BTreeSet<String> = words.chain(names).map(str::to_owned).collect();
    if !names.is_empty() {
        return names;
    }
    let manifest = def
        .manifest
        .as_ref()
        .and_then(|manifest| manifest.value.rsplit_once('/'));
    let root = def.root.as_ref().map(|root| root.value.as_str());
    let start = folder(root.or(manifest.map(|(folder, _)| folder)).unwrap_or(""));
    of_folder(&start, tree)
}

/// Every package of a workspace, or the one package in a folder of it.
fn of_folder(start: &str, tree: &Facts<'_>) -> BTreeSet<String> {
    let workspace = tree.cargo_workspace(start);
    let manifest = format!("{start}/Cargo.toml");
    let only = if workspace == start {
        Globs::all()
    } else {
        Globs::new(std::iter::once(manifest.as_str()))
    };
    tree.cargo_packages(&workspace, &only).into_iter().collect()
}
