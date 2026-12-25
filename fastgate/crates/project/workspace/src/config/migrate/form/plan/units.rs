//! The old targets that run a linter, a formatter or a type checker. In the new form they belong
//! to every boundary of their language that they read, not to one of their own.

use super::cover::{Globs, folder, joined};
use super::role::{CheckKind, Role, language, role};
use crate::config::de::Sourced;
use crate::config::form::facts::Facts;
use crate::config::form::keys::words::Language;
use crate::config::form::yaml::{Map, Yaml};
use crate::config::keys::project::ProjectFile;
use crate::config::keys::target::{Runner, TargetDef};

pub(in crate::config::migrate::form) struct Unit<'a> {
    pub name: &'a str,
    pub boundary: &'a str,
    pub target: &'a Sourced<TargetDef>,
    pub language: Language,
    pub kind: CheckKind,
    /// The folder in which the tool runs, from the main folder.
    pub root: String,
    /// The files that it reads.
    pub files: Globs,
}

pub(in crate::config::migrate::form) fn units(project: &ProjectFile) -> Vec<Unit<'_>> {
    let targets = project.target.iter();
    targets
        .filter_map(|(name, target)| unit(name, target))
        .collect()
}

fn unit<'a>(name: &'a str, target: &'a Sourced<TargetDef>) -> Option<Unit<'a>> {
    let def = &target.value;
    let Role::Check(kind) = role(def) else {
        return None;
    };
    let root = folder(def.root.as_ref().map_or("", |root| &root.value));
    let mut files: Vec<String> = def
        .paths
        .iter()
        .map(|path| joined(&root, &path.value))
        .collect();
    if files.iter().all(|path| path.starts_with('!')) {
        files.insert(0, root.clone());
    }
    Some(Unit {
        name,
        boundary: &def.boundary.as_ref()?.value,
        target,
        language: language(def.runner)?,
        kind,
        root,
        files: Globs::new(files.iter().map(String::as_str)),
    })
}

/// The project file that a type check of TypeScript starts with, from the main folder.
pub(in crate::config::migrate::form) fn project(
    def: &TargetDef,
    facts: &Facts<'_>,
) -> Option<String> {
    if !matches!(def.runner, Runner::Tsc | Runner::BunCheck) {
        return None;
    }
    let root = folder(def.root.as_ref().map_or("", |root| &root.value));
    match &def.project_file {
        Some(file) => Some(joined(&root, &file.value)),
        None => facts.tsconfig(&root),
    }
}

/// What the call of a tool says beyond its files: the settings of `lint`, `format` or `typecheck`.
pub(in crate::config::migrate::form) fn settings(unit: &Unit<'_>) -> Map {
    let mut map = Map::lines();
    let mut flags = Vec::new();
    let mut platform = None;
    let mut features = Vec::new();
    let mut words = unit
        .target
        .value
        .args
        .iter()
        .map(|word| word.value.as_str());
    let rust = unit.language == Language::Rust;
    while let Some(word) = words.next() {
        let (name, value) = word
            .split_once('=')
            .map_or((word, None), |(n, v)| (n, Some(v)));
        match name {
            "--target" if rust => platform = value.or_else(|| words.next()),
            "--features" | "-F" if rust => {
                let list = value.or_else(|| words.next()).unwrap_or_default();
                features.extend(list.split([',', ' ']).map(str::to_owned));
            }
            _ => flags.push(crate::config::migrate::form::braces::word(word)),
        }
    }
    map.put_full("flags", flags);
    if let Some(platform) = platform {
        map.put("platform", platform);
    }
    map.put_full("features", features);
    map
}

/// The same settings without what a second run of a check can't say.
pub(in crate::config::migrate::form) fn plain(map: &Map) -> Yaml {
    let mut map = map.clone();
    map.shape = Default::default();
    Yaml::Map(map)
}
