//! The files of fastgate's home: `fastgate.yaml` for this computer, and `languages/rust.yaml` for
//! where it builds. Every version on the computer reads them, so a key that this version does not
//! know is a warning. A key that can change a result is a fault, because it belongs to the project.

use super::super::found::Found;
use super::super::{Layer, LayerKind, lenient};
use crate::config::de::{Sink, check_fields};
use crate::config::form::files::Shelf;
use crate::config::form::home::{not_read, old_sets};
use crate::config::form::keys::home::{Home, HomeRust};
use crate::config::form::keys::words::Language;
use crate::config::form::typed;
use crate::config::tree::{Entry, Node, yaml_doc};
use fastgate_base::config_files::{MAIN, OLD_MAIN};
use fastgate_diag::{Diagnostic, Severity, codes};
use std::path::{Path, PathBuf};

/// The file of the settings in the home `folder`.
pub(in crate::config::load) fn file(folder: &Path) -> PathBuf {
    folder.join(MAIN)
}

/// Which part of a home counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::config::load) enum Wanted {
    All,
    /// Everything except the reserve, because another folder cannot override the home's reserve.
    Settings,
    /// The reserve alone, because another folder has the settings.
    Reserve,
}

/// The keys of a project's file that the home does not take.
const OF_A_PROJECT: &[&str] = &[
    "min-version",
    "id",
    "gate",
    "merge",
    "quiet",
    "strict",
    "checks.reuse",
    "checks.wrap",
    "checks.env",
    "checks.variables",
    "checks.data-names",
    "vulnerabilities.fail-on",
    "vulnerabilities.exclude",
    "vulnerabilities.development",
    "vulnerabilities.accept",
];

/// The home's files: this computer's own settings, and the lowest values of every project, both in
/// the words of the files.
pub(in crate::config::load) struct HomeFiles {
    pub(crate) layers: Vec<Layer>,
    pub(crate) base: Node,
}

impl HomeFiles {
    pub(crate) fn none() -> Self {
        Self {
            layers: Vec::new(),
            base: Node::empty_table(),
        }
    }
}

/// Reads what is wanted of the home in `folder`.
pub(in crate::config::load) fn read(folder: &Path, wanted: Wanted, found: &mut Found) -> HomeFiles {
    let mut home = HomeFiles::none();
    // The file of a language counts in a home without a `fastgate.yaml` too.
    if wanted != Wanted::Reserve
        && let Some(rust) = languages(folder, found)
    {
        home.base.put(&[Shelf::Languages.name(), "rust"], rust);
    }
    let file = file(folder);
    let is_there = found.optional_present(&file) == Some(true);
    old_file(&folder.join(OLD_MAIN), is_there, found);
    let Some(mut tree) = is_there.then(|| file_tree(&file, found)).flatten() else {
        return home;
    };
    if let Some(entry) = tree.take(&["run-graph"]) {
        let diag = super::super::global::retired_graph("the run-graph line", entry.node.text());
        found.report(entry.key_source.place(diag, "run-graph"));
    }
    refuse(&mut tree, "", OF_A_PROJECT, MAIN, found);
    let mut tree = known::<Home>(tree, "", found);
    let kind = match wanted {
        Wanted::All | Wanted::Settings => {
            if wanted == Wanted::Settings
                && let Some(reserve) = tree.take(&["reserve"])
            {
                let warning = Diagnostic::warning(
                    &codes::config::MOVED_RESERVE,
                    "the reserve is read from the fastgate home",
                );
                found
                    .warnings
                    .push(reserve.key_source.place(warning, "reserve"));
            }
            if let Some(checks) = tree.take(&["checks"]) {
                let faults = typed::bad_limits(&checks.node, "checks");
                found.faults.extend(faults);
                home.base.put(&["checks"], checks);
            }
            LayerKind::Global
        }
        Wanted::Reserve => {
            if let Some(table) = tree.table_mut() {
                table.entries.retain(|key, _| key == "reserve");
            }
            LayerKind::Reserve
        }
    };
    home.layers.push(Layer {
        kind,
        file: Some(file),
        tree,
    });
    home
}

/// The settings that an older fastgate kept in the home. Alone they stop every command, because
/// running as if nothing were set would hide them. Beside a new file they are only left over.
fn old_file(file: &Path, has_new: bool, found: &mut Found) {
    if !old_sets(file) {
        return;
    }
    if has_new {
        found.warnings.push(leftover(file));
        return;
    }
    let mut fault = not_read(file);
    fault.severity = Severity::Error;
    found.faults.push(fault);
}

fn leftover(file: &Path) -> Diagnostic {
    let why = format!(
        "{} is not read any more by this version because `{MAIN}` stands beside it. Keep it while older versions still use it",
        file.display()
    );
    Diagnostic::warning(&codes::config::OLD_LAYOUT, why)
        .next("fastgate help home-folder")
        .at(fastgate_diag::Location::file(file.to_owned()))
}

fn file_tree(file: &Path, found: &mut Found) -> Option<Node> {
    let text = found.read_file(file)?;
    let tree = yaml_doc::parse_file(&text, file);
    tree.map_err(|fault| found.faults.push(*fault)).ok()
}

/// `languages/rust.yaml` of the home. Every other language's file can only change results.
fn languages(folder: &Path, found: &mut Found) -> Option<Entry> {
    let mut rust = None;
    for language in Language::ALL {
        let name = format!("{}/{}.yaml", Shelf::Languages.name(), language.word());
        let file = folder.join(&name);
        if found.optional_present(&file) != Some(true) {
            continue;
        }
        let Some(mut tree) = file_tree(&file, found) else {
            continue;
        };
        let keys = |tree: &Node| -> Vec<String> {
            let table = tree.table().into_iter();
            table
                .flat_map(|table| table.entries.keys().cloned())
                .collect()
        };
        let newer = newer_keys(language, &tree);
        let own = |key: &String| {
            let here = language == Language::Rust;
            (here && matches!(key.as_str(), "target-dir" | "share-builds")) || newer.contains(key)
        };
        let others: Vec<String> = keys(&tree).into_iter().filter(|key| !own(key)).collect();
        let others: Vec<&str> = others.iter().map(String::as_str).collect();
        refuse(&mut tree, "", &others, &name, found);
        let key = format!("{}.{}", Shelf::Languages.name(), language.word());
        let node = known::<HomeRust>(tree, &key, found);
        if language == Language::Rust {
            let key_source = node.source.clone();
            rust = Some(Entry { key_source, node });
        }
    }
    rust
}

/// The keys that no file of the language has in this version.
fn newer_keys(language: Language, tree: &Node) -> Vec<String> {
    let mut whole = Node::empty_table();
    let entry = Entry {
        key_source: tree.source.clone(),
        node: tree.clone(),
    };
    whole.put(&[Shelf::Languages.name(), language.word()], entry);
    let faults = typed::faults(&whole).into_iter();
    let unknown = faults.filter(|fault| fault.code.id == codes::config::UNKNOWN_KEY.id);
    let keys = unknown.filter_map(|fault| fault.location?.key);
    let above = format!("{}.{}.", Shelf::Languages.name(), language.word());
    let own = keys.filter_map(|key| key.strip_prefix(&above).map(str::to_owned));
    own.filter(|key| !key.contains('.')).collect()
}

/// Takes out each key that belongs to a project, with a fault.
fn refuse(tree: &mut Node, parent: &str, keys: &[&str], file: &str, found: &mut Found) {
    for key in keys {
        let path: Vec<&str> = key.split('.').collect();
        if let Some(entry) = tree.take(&path) {
            let why = format!(
                "`{key}` can change a result, so it belongs in the project: .fastgate/{file}"
            );
            let fault = Diagnostic::error(&codes::config::NOT_IN_INCLUDE, why);
            let key = crate::config::tree::join_key(parent, key);
            found.faults.push(entry.key_source.place(fault, &key));
        }
    }
}

/// The tree without the keys that this version does not know, and with a fault for each bad value.
fn known<T: serde::de::DeserializeOwned>(tree: Node, key: &str, found: &mut Found) -> Node {
    let sink = Sink::default();
    check_fields::<T>(&tree, key, &sink);
    let (unknown, bad) = sink
        .into_diagnostics()
        .into_iter()
        .partition(|d: &Diagnostic| d.code.id == codes::config::UNKNOWN_KEY.id);
    let bad: Vec<Diagnostic> = bad;
    found.faults.extend(bad);
    lenient::drop_keys(tree, key, unknown, &mut found.warnings)
}
