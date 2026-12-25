//! The settings pages' side of the program: every setting from the workspace's catalogue, for
//! the project the view was opened in, and one setting saved in one layer's file. This module
//! only finds the project and turns the workspace's types into the view's.

use fastgate_tui::catalogue as view;
use std::path::Path;

#[cfg(feature = "schema")]
use fastgate_workspace::config::catalogue as work;

/// Every setting for the project the view was opened in, the home at `home`.
#[cfg(feature = "schema")]
pub(super) fn read(home: &Path) -> Result<view::Catalogue, String> {
    let options = options(home)?;
    let read = work::read(&options);
    let offered = crate::commands::setup::offered_keys();
    Ok(catalogue(read, &offered))
}

/// Saves one setting in one layer's file, for the project the view was opened in.
#[cfg(feature = "schema")]
pub(super) fn save(
    home: &Path,
    layer: view::Layer,
    key: &str,
    change: view::Change,
) -> Result<view::Saved, String> {
    let options = options(home)?;
    let saved = work::save(&options, layer_to(layer), key, change_to(change))?;
    Ok(view::Saved {
        file: saved.file.display().to_string(),
        changed: saved.changed,
        in_force: saved.in_force.map(held),
    })
}

/// Takes the recommended option of each of `keys`, setup's choices among them, and gives back the
/// files of the home that changed.
#[cfg(feature = "schema")]
pub(super) fn take_advice(home: &Path, keys: &[String]) -> Result<Vec<String>, String> {
    let keys = crate::commands::setup::recommended(keys).map_err(super::local::said)?;
    let files = work::unset(&options(home)?, &keys)?;
    Ok(files
        .iter()
        .map(|file| file.display().to_string())
        .collect())
}

#[cfg(not(feature = "schema"))]
pub(super) fn take_advice(_: &Path, _: &[String]) -> Result<Vec<String>, String> {
    Err("this build of fastgate cannot change its settings".into())
}

/// The text of one of the project's config files; the program checks it is one.
#[cfg(feature = "schema")]
pub(super) fn config_file(home: &Path, path: &str) -> Result<String, String> {
    work::config_file(&options(home)?, Path::new(path))
}

#[cfg(not(feature = "schema"))]
pub(super) fn config_file(_: &Path, _: &str) -> Result<String, String> {
    Err("this build of fastgate cannot read its config files".into())
}

#[cfg(not(feature = "schema"))]
pub(super) fn read(_: &Path) -> Result<view::Catalogue, String> {
    Err("this build of fastgate cannot list its settings".into())
}

#[cfg(not(feature = "schema"))]
pub(super) fn save(
    _: &Path,
    _: view::Layer,
    _: &str,
    _: view::Change,
) -> Result<view::Saved, String> {
    Err("this build of fastgate cannot change its settings".into())
}

/// The load options a command run here would have, with no flags: the project is found from the
/// folder the view was opened in, and the variables are this process's own.
#[cfg(feature = "schema")]
fn options(home: &Path) -> Result<fastgate_workspace::config::LoadOptions, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("this folder cannot be read: {e}"))?;
    let read = fastgate_workspace::config::LoadOptions::from_process(
        cwd,
        None,
        Some(home.to_path_buf()),
        Vec::new(),
        &[],
    );
    let said = |faults: Vec<fastgate_diag::Diagnostic>| {
        let words: Vec<String> = faults.iter().map(ToString::to_string).collect();
        words.join("; ")
    };
    read.map(|(options, _)| options).map_err(said)
}

#[cfg(feature = "schema")]
fn catalogue(read: work::Catalogue, offered: &[String]) -> view::Catalogue {
    let shown = |p: &Path| p.display().to_string();
    view::Catalogue {
        root: read.root.as_deref().map(shown),
        sources: read.sources.iter().map(|s| source(s, shown)).collect(),
        files: read
            .files
            .iter()
            .map(|(l, f)| (layer_from(*l), shown(f)))
            .collect(),
        entries: read
            .entries
            .into_iter()
            .map(|e| entry(e, offered))
            .collect(),
        problems: read.problems,
    }
}

#[cfg(feature = "schema")]
fn source(source: &work::Source, shown: impl Fn(&Path) -> String) -> view::Source {
    view::Source {
        file: shown(&source.file),
        role: source.role.to_owned(),
        layer: layer_from(source.layer),
        keys: source.keys.clone(),
    }
}

#[cfg(feature = "schema")]
fn entry(entry: work::Entry, offered: &[String]) -> view::Entry {
    let setup = offered.iter().find(|k| **k == entry.key).cloned();
    let files = entry.files.into_iter();
    let files = files.map(|(layer, file)| (layer_from(layer), file.display().to_string()));
    view::Entry {
        key: entry.key,
        group: entry.group,
        name: entry.name,
        about: entry.about,
        kind: kind(entry.kind),
        default: entry.default,
        files: files.collect(),
        set: entry.set.into_iter().map(held).collect(),
        note: entry.note,
        setup,
    }
}

#[cfg(feature = "schema")]
fn kind(kind: work::Kind) -> view::Kind {
    match kind {
        work::Kind::Flag => view::Kind::Flag,
        work::Kind::Number { min, max } => view::Kind::Number { min, max },
        work::Kind::Text { pattern, example } => view::Kind::Text { pattern, example },
        work::Kind::OneOf(values) => view::Kind::OneOf(values),
        work::Kind::List => view::Kind::List,
        work::Kind::Other => view::Kind::Other,
    }
}

#[cfg(feature = "schema")]
fn held(held: work::Held) -> view::Held {
    let from = match held.origin {
        work::Origin::Default => view::From::Default,
        work::Origin::Layer(layer) => view::From::Layer(layer_from(layer)),
        work::Origin::Other => view::From::Other,
        work::Origin::Env(var) => view::From::Env(var),
        work::Origin::Flag(flag) => view::From::Flag(flag),
    };
    view::Held {
        value: held.value,
        from,
        file: held.file,
    }
}

#[cfg(feature = "schema")]
fn layer_from(layer: work::Layer) -> view::Layer {
    match layer {
        work::Layer::Global => view::Layer::Global,
        work::Layer::Project => view::Layer::Project,
        work::Layer::Local => view::Layer::Local,
    }
}

#[cfg(feature = "schema")]
fn layer_to(layer: view::Layer) -> work::Layer {
    match layer {
        view::Layer::Global => work::Layer::Global,
        view::Layer::Project => work::Layer::Project,
        view::Layer::Local => work::Layer::Local,
    }
}

#[cfg(feature = "schema")]
fn change_to(change: view::Change) -> work::Change {
    let value = |value: view::Value| match value {
        view::Value::Flag(on) => work::Value::Flag(on),
        view::Value::Number(n) => work::Value::Number(n),
        view::Value::Text(text) => work::Value::Text(text),
        view::Value::List(items) => work::Value::List(items),
    };
    match change {
        view::Change::Set(v) => work::Change::Set(value(v)),
        view::Change::Remove => work::Change::Remove,
    }
}
