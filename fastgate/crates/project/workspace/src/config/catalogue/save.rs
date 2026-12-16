//! Changes one setting in one layer's own file. The new text is loaded with the real loader
//! before anything is written, so a change that fastgate would refuse to start with is refused
//! here with the loader's own words, and the file is left as it was.

mod pointed;

use super::walk::{self, Leaf};
use super::{Change, Held, Layer, Places, Saved, held, kind, said};
use crate::config::edit;
use crate::config::load::{self, LayerKind, LoadOptions};
use crate::config::view::key_path;
use std::path::{Path, PathBuf};

/// Sets or removes `key` in `layer`'s file, for the project `options` find, keeping the file's
/// comments and every other key. Nothing is written when the file already says so, or when the
/// key is not one the file may hold, or when the config would not load after the change.
pub fn save(
    options: &LoadOptions,
    layer: Layer,
    key: &str,
    change: Change,
) -> Result<Saved, String> {
    let names = key_path::steps(key)?;
    let owned: Vec<String> = names.into_iter().map(|s| s.name).collect();
    let path: Vec<&str> = owned.iter().map(String::as_str).collect();
    let leaf = known(layer, &path, key)?;
    let root = load::find(&options.find).ok().map(|(root, _)| root);
    let places = Places::new(options.home.as_deref(), root.as_deref());
    let file = places.file(layer).ok_or_else(|| outside(layer))?;
    let loaded = load::load(options).ok();
    if layer != Layer::Global {
        elsewhere(loaded.as_ref(), &places, layer, &path)?;
    }
    let to = match change {
        Change::Set(value) => {
            let fitted = kind::fit(&value, &leaf.alts).map_err(|why| format!("`{key}`: {why}"))?;
            Some(fitted)
        }
        Change::Remove => None,
    };
    if let Some(settings) = pointed(loaded.as_ref(), &places, &path) {
        return pointed::save(options, &places, layer, (&leaf, key), &settings, to);
    }
    let old = current(&file, layer)?;
    let new = edit::edited_at(&old, &path, to)?;
    if edit::same_values(&old, &new) {
        let in_force = in_force(options, &places, layer, &leaf)?;
        return Ok(saved(file, false, in_force));
    }
    check(options, layer, &file, &new)?;
    // A write whose folder flush failed has still landed, so it is not tried again.
    let _landed =
        fastgate_base::fs::atomic::write(&file, new.as_bytes()).map_err(|d| d.to_string())?;
    let in_force = in_force(options, &places, layer, &leaf)?;
    Ok(saved(file, true, in_force))
}

/// The settings file a boundary's key is read from, when `fastgate.toml` points it there: the
/// loader then reads the key from that file's layer.
fn pointed(loaded: Option<&load::Loaded>, places: &Places, path: &[&str]) -> Option<PathBuf> {
    let ["boundary", name, _] = path else {
        return None;
    };
    let file = places.settings_file(name)?;
    let layers = &loaded?.layers;
    let from = layers
        .iter()
        .find(|l| l.file.as_deref() == Some(file.as_path()))?;
    from.tree.at(path).is_some().then_some(file)
}

pub(super) fn saved(file: PathBuf, changed: bool, in_force: Option<Held>) -> Saved {
    Saved {
        file,
        changed,
        in_force,
    }
}

/// The key as the layer's schema and file rules know it, or why the file may not hold it.
fn known(layer: Layer, path: &[&str], key: &str) -> Result<Leaf, String> {
    let other = match layer {
        Layer::Global => Layer::Project,
        Layer::Project | Layer::Local => Layer::Global,
    };
    let leaf = walk::leaf_at(layer, path).ok_or_else(|| match other {
        _ if walk::leaf_at(other, path).is_none() => format!("fastgate has no setting `{key}`"),
        Layer::Project => {
            format!("`{key}` is a project setting; it cannot be kept for every project")
        }
        _ => format!("`{key}` is kept for the whole machine, in the global fastgate.toml"),
    })?;
    if layer != Layer::Project && walk::project_only(path) {
        return Err(format!(
            "`{key}` is shared by everyone who works on the project; change it on the Project page"
        ));
    }
    if let Some(why) = load::roles::refusal(&layer.kind(), path) {
        return Err(why.replace("is set in this file", "cannot be kept in this file"));
    }
    if matches!(leaf.kind, super::Kind::Other) {
        return Err(format!(
            "`{key}` is a list of tables; change it in the file"
        ));
    }
    Ok(leaf)
}

pub(super) fn outside(layer: Layer) -> String {
    match layer {
        Layer::Global => "fastgate's home could not be found".to_owned(),
        Layer::Project | Layer::Local => {
            "this folder is in no fastgate project, so it has no project settings".to_owned()
        }
    }
}

/// Refuses a key that another file of the same part already sets, because the two would clash
/// and fastgate would refuse to start; the person changes it in that file.
fn elsewhere(
    loaded: Option<&load::Loaded>,
    places: &Places,
    layer: Layer,
    path: &[&str],
) -> Result<(), String> {
    let Some(loaded) = loaded else {
        return Ok(());
    };
    let same_part = |kind: &LayerKind| match layer {
        Layer::Project => *kind == LayerKind::Include,
        Layer::Local => *kind == LayerKind::Local,
        Layer::Global => false,
    };
    let other = loaded.layers.iter().find(|l| {
        let own = l.file.as_deref().and_then(|f| places.layer_of(f)) == Some(layer);
        same_part(&l.kind) && !own && l.tree.at(path).is_some()
    });
    match other.and_then(|l| l.file.as_deref()) {
        Some(file) => Err(format!(
            "`{}` is set in {}; change it there",
            path.join("."),
            file.display()
        )),
        None => Ok(()),
    }
}

/// The file's text, or nothing when it is not there yet. The project's own file must exist,
/// because it is what makes a folder a project.
pub(super) fn current(file: &Path, layer: Layer) -> Result<String, String> {
    match std::fs::read(file) {
        Ok(bytes) => {
            String::from_utf8(bytes).map_err(|_| format!("{} is not UTF-8 text", file.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && layer != Layer::Project => {
            Ok(String::new())
        }
        Err(e) => Err(format!("{} could not be read: {e}", file.display())),
    }
}

/// Loads the config with `text` as `file`, and refuses with the loader's words when it fails.
/// A change to the global file is also loaded under the project, when the project loads now, so
/// a global value cannot break it unseen.
fn check(options: &LoadOptions, layer: Layer, file: &Path, text: &str) -> Result<(), String> {
    let refused = would_not_start;
    if layer == Layer::Global {
        let home = options.home.as_deref().ok_or_else(|| outside(layer))?;
        load::load_global_instead(home, text).map_err(refused)?;
        if load::find(&options.find).is_err() || load::load(options).is_err() {
            return Ok(());
        }
    }
    load::load_instead(options, file, text)
        .map(drop)
        .map_err(refused)
}

/// A refusal in the loader's own words.
pub(super) fn would_not_start(faults: Vec<fastgate_diag::Diagnostic>) -> String {
    let words = said(&faults);
    format!(
        "fastgate would not start with this change: {}",
        words.join("; ")
    )
}

/// What is in force for the leaf's key now, read again from the files.
pub(super) fn in_force(
    options: &LoadOptions,
    places: &Places,
    layer: Layer,
    leaf: &Leaf,
) -> Result<Option<Held>, String> {
    let path: Vec<&str> = leaf.path.iter().map(String::as_str).collect();
    let layers = match (layer, load::load(options)) {
        (_, Ok(loaded)) => loaded.layers,
        (Layer::Global, Err(_)) => {
            let home = options.home.as_deref().ok_or_else(|| outside(layer))?;
            let global = load::load_global(home).map_err(|f| said(&f).join("; "))?;
            vec![load::Layer {
                kind: LayerKind::Global,
                file: Some(global.file),
                tree: global.tree,
            }]
        }
        (_, Err(faults)) => return Err(said(&faults).join("; ")),
    };
    let set = held::values(&layers, places, &path, &leaf.kind);
    let default = leaf.default.clone().map(|value| Held {
        value,
        origin: super::Origin::Default,
        file: String::new(),
    });
    Ok(set.into_iter().next().or(default))
}
