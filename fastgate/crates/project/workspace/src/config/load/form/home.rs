//! The files of fastgate's home: `fastgate.yaml` for this computer, and `languages/rust.yaml` for
//! where it builds. Every version on the computer reads them, so a key that this version does not
//! know is a warning. A key that can change a result is a fault, because it belongs to the project.

use super::super::layers::{Found, MachineRole, global_layer};
use super::super::{Layer, LayerKind, lenient};
use crate::config::de::{Sink, check_fields};
use crate::config::form::files::Shelf;
use crate::config::form::keys::home::{Home, HomeRust};
use crate::config::form::keys::words::Language;
use crate::config::form::typed;
use crate::config::keys::global::GLOBAL_FILE;
use crate::config::tree::{Entry, Node, yaml_doc};
use fastgate_diag::{Diagnostic, codes};
use std::path::{Path, PathBuf};

/// The home's own file in the new form.
const HOME_FILE: &str = "fastgate.yaml";

/// The file of the settings in the home `folder`.
pub(in crate::config::load) fn file(folder: &Path) -> PathBuf {
    let new = folder.join(HOME_FILE);
    match super::reads_old() && !new.is_file() {
        true => folder.join(GLOBAL_FILE),
        false => new,
    }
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

/// Where each key stands in the model, when that is another place.
const MOVED: &[(&str, &[&str])] = &[
    ("check-updates", &["general", "check-updates"]),
    ("show-insights", &["general", "show-insights"]),
    ("run-graph", &["cache", "run-graph"]),
];

/// The home's files: the machine's own part in the model's words, and the lowest values of every
/// project in the words of its files.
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

/// Reads the home in `folder` for `role`.
pub(in crate::config::load) fn read(
    folder: &Path,
    role: MachineRole,
    found: &mut Found,
) -> HomeFiles {
    let mut home = HomeFiles::none();
    let reserve_only = matches!(role, MachineRole::Reserve);
    if !reserve_only && let Some(rust) = languages(folder, found) {
        home.base.put(&[Shelf::Languages.name(), "rust"], rust);
    }
    let (file, old) = (folder.join(HOME_FILE), folder.join(GLOBAL_FILE));
    let Some(true) = found.optional_present(&file) else {
        home.layers = old_file(&old, role, found);
        return home;
    };
    if old.is_file() {
        found.warnings.push(leftover(&old));
    }
    let Some(mut tree) = file_tree(&file, found) else {
        return home;
    };
    refuse(&mut tree, "", OF_A_PROJECT, "fastgate.yaml", found);
    let mut tree = known::<Home>(tree, "", found);
    if let Some(checks) = tree.take(&["checks"]).filter(|_| !reserve_only) {
        home.base.put(&["checks"], checks);
    }
    if reserve_only && let Some(table) = tree.table_mut() {
        table.entries.retain(|key, _| key == "reserve");
    }
    for (key, path) in MOVED {
        if let Some(mut entry) = tree.take(&[key]) {
            entry.node.original_key = Some((*key).to_owned());
            tree.put(path, entry);
        }
    }
    let kind = match reserve_only {
        true => LayerKind::Reserve,
        false => LayerKind::Global,
    };
    home.layers.push(Layer {
        kind,
        file: Some(file),
        tree,
    });
    home
}

/// The home file of fastgate 0.8, which only a build that reads the old form takes.
fn old_file(file: &Path, role: MachineRole, found: &mut Found) -> Vec<Layer> {
    if super::reads_old() {
        return global_layer(file, role, found).into_iter().collect();
    }
    if file.is_file() {
        let why = "this file has the form of fastgate 0.8. `fastgate config migrate --global` shows \
                   the new one, and `fastgate config migrate --global --write` writes it";
        let fault = Diagnostic::error(&codes::config::OLD_LAYOUT, why);
        let at = fastgate_diag::Location::file(file.to_owned());
        found.faults.push(fault.at(at));
    }
    Vec::new()
}

fn leftover(file: &Path) -> Diagnostic {
    let why = format!(
        "{} is not read any more, because `{HOME_FILE}` stands beside it. Delete it",
        file.display()
    );
    Diagnostic::warning(&codes::config::OLD_LAYOUT, why)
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
            table.flat_map(|table| table.entries.keys().cloned()).collect()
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
