//! Changes one setting in the file that holds it: one of the home's, one of the project's
//! `.fastgate/`, or the same file in `.fastgate/local/`. The new text is loaded with the real
//! loader before anything is written, so a change that fastgate would refuse to start with is
//! refused here with the loader's own words, and the file is left as it was.

use super::kind::Takes;
use super::places::{self, Places};
use super::{Change, Kind, Layer, Saved, State, entries, said};
use crate::config::edit::{self, ByHand};
use crate::config::form::home::{old_alone, wants_migration};
use crate::config::load::{self, LoadOptions};
use crate::config::view::files::Values;
use crate::config::view::files::address::{self, Address};
use crate::config::view::files::shape;
use crate::config::view::key_path;
use crate::config::view::schema::{self, File};
use fastgate_base::fs::atomic;
use fastgate_diag::Diagnostic;
use serde_json::Value as Json;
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
    let places = Places::new(options);
    let state = State::read(options, &places, &mut Vec::new());
    let values = state.values();
    let spot = Spot::find(&places, &values, layer, key)?;
    let old = current(&places, layer, &spot.file)?;
    let to = match change {
        Change::Set(value) => {
            let takes = Takes::of(spot.kind, spot.at.inside());
            let was = spot.held_in(&values, &places, layer);
            let fitted = takes.fit(&value, was.as_ref());
            Some(fitted.map_err(|why| format!("`{key}`: {why}"))?)
        }
        Change::Remove => None,
    };
    let new = edited(&spot.file, &old, &spot.at, to.as_ref())?;
    let changed = new != old;
    if changed {
        check(options, layer, &[(spot.file.clone(), new.clone())])?;
        write(&spot.file, &new)?;
    }
    let state = State::read(options, &places, &mut Vec::new());
    Ok(Saved {
        in_force: entries::in_force(&state.values(), &places, &spot.at),
        file: spot.file,
        changed,
    })
}

/// Takes every one of `keys` out of the home's files, so fastgate's defaults hold for them,
/// keeping the comments and every other key. It gives back the files that changed. Nothing is
/// written when the config would not load after the change.
pub fn unset(options: &LoadOptions, keys: &[String]) -> Result<Vec<PathBuf>, String> {
    let layer = Layer::Global;
    let places = Places::new(options);
    let mut texts: Vec<(PathBuf, String, String)> = Vec::new();
    for key in keys {
        let spot = Spot::find(&places, &Values::default(), layer, key)?;
        if !texts.iter().any(|(file, ..)| *file == spot.file) {
            let old = current(&places, layer, &spot.file)?;
            texts.push((spot.file.clone(), old.clone(), old));
        }
        for (file, _, new) in texts.iter_mut().filter(|(file, ..)| *file == spot.file) {
            *new = edited(file, new, &spot.at, None)?;
        }
    }
    texts.retain(|(_, old, new)| old != new);
    let new: Vec<_> = texts
        .into_iter()
        .map(|(file, _, new)| (file, new))
        .collect();
    if !new.is_empty() {
        check(options, layer, &new)?;
    }
    for (file, text) in &new {
        write(file, text)?;
    }
    Ok(new.into_iter().map(|(file, _)| file).collect())
}

/// Where one layer keeps a key.
struct Spot {
    at: Address,
    kind: File,
    file: PathBuf,
}

impl Spot {
    /// The place of `key` in the files of `layer`, or why none of them may hold it.
    fn find(places: &Places, values: &Values<'_>, layer: Layer, key: &str) -> Result<Self, String> {
        let steps = key_path::steps(key)?;
        let readings = address::readings(&steps, values.project);
        let known = |layer: Layer| readings.iter().find(|at| places::kind(layer, at).is_some());
        let Some(at) = known(layer) else {
            return Err(no_place(
                layer,
                key,
                Layer::ALL.into_iter().any(|l| known(l).is_some()),
            ));
        };
        let (kind, file) = places.holder(layer, at).ok_or_else(|| outside(layer))?;
        let shape = shape::find(schema::of(kind), at.inside());
        let names = at.names();
        let set = values.set(&names);
        let nested = shape.is_ok_and(|shape| shape.kind == "table");
        if nested || entries::kind(layer, at, &set).is_none_or(|kind| kind == Kind::Other) {
            return Err(format!(
                "`{key}` is changed in the file, {}",
                file.display()
            ));
        }
        Ok(Self {
            at: at.clone(),
            kind,
            file,
        })
    }

    /// The value that the file of this layer has now.
    fn held_in(&self, values: &Values<'_>, places: &Places, layer: Layer) -> Option<Json> {
        let set = values.set(&self.at.names()).into_iter();
        let mut own = set.filter(|node| {
            let file = node.source.file().map(|file| places.absolute(file));
            file.is_some_and(|file| places.layer_of(&file) == Some(layer))
        });
        own.next().map(|node| node.to_json())
    }
}

fn no_place(layer: Layer, key: &str, elsewhere: bool) -> String {
    match layer {
        _ if !elsewhere => format!("fastgate has no setting `{key}`"),
        Layer::Global => {
            format!("`{key}` is a project setting; it cannot be kept for every project")
        }
        Layer::Project | Layer::Local => {
            format!("`{key}` is kept for the whole machine, in fastgate's home")
        }
    }
}

fn outside(layer: Layer) -> String {
    match layer {
        Layer::Global => "fastgate's home could not be found".to_owned(),
        Layer::Project | Layer::Local => {
            "this folder is in no fastgate project, so it has no project settings".to_owned()
        }
    }
}

/// The file's text, or nothing when it is not there yet. A home that still has the settings of an
/// older fastgate gets no new file beside them, because the old ones would not be read any more.
fn current(places: &Places, layer: Layer, file: &Path) -> Result<String, String> {
    let home = places.home.as_deref().filter(|_| layer == Layer::Global);
    if let Some(old) = home.and_then(old_alone) {
        return Err(wants_migration(&old).to_string());
    }
    let shown = file.display();
    match load::read_regular(file) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{shown} could not be read: {e}")),
    }
}

fn edited(file: &Path, text: &str, at: &Address, to: Option<&Json>) -> Result<String, String> {
    let inside: Vec<&str> = at.inside().iter().map(|step| step.name.as_str()).collect();
    let by_hand = |why: ByHand| format!("{} was not changed: {why}", file.display());
    edit::edited_at(text, &inside, to).map_err(by_hand)
}

/// Loads the config with the new texts, and refuses with the loader's words when it fails. A change
/// to the home is also loaded under the project, when the project loads now, so a value there
/// cannot break it unseen.
fn check(options: &LoadOptions, layer: Layer, new: &[(PathBuf, String)]) -> Result<(), String> {
    if layer == Layer::Global {
        let home = options.home.as_deref().ok_or_else(|| outside(layer))?;
        load::load_global_given(home, new.to_vec()).map_err(would_not_start)?;
        if load::load(options).is_err() {
            return Ok(());
        }
    }
    let loaded = load::load_given(options, new.to_vec());
    loaded.map(drop).map_err(would_not_start)
}

/// A refusal in the loader's own words.
fn would_not_start(faults: Vec<Diagnostic>) -> String {
    let words = said(&faults).join("; ");
    format!("fastgate would not start with this change: {words}")
}

fn write(file: &Path, text: &str) -> Result<(), String> {
    if let Some(folder) = file.parent() {
        std::fs::create_dir_all(folder).map_err(|e| format!("{}: {e}", folder.display()))?;
    }
    // A write whose folder flush failed has still landed, so it is not tried again.
    let landed = atomic::write(file, text.as_bytes());
    landed.map(drop).map_err(|why| why.to_string())
}
