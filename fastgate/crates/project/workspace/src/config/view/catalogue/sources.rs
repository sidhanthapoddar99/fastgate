//! The config files besides the ones for the settings of the whole project: one for each boundary,
//! language, recipe and resource, the skip list and the ignore list. They come from what the
//! loader already read, so no file is read again.

use super::places::Places;
use super::{Layer, entries::word};
use crate::config::form::files::{self, Kind};
use crate::config::load::{FASTIGNORE, Loaded};
use crate::config::tree::Node;
use crate::config::view::files::{Values, dotted, leaves};
use std::path::{Path, PathBuf};

/// One config file with a part of the settings.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Source {
    /// Absolute.
    pub file: PathBuf,
    /// What it is: `boundary`, `language`, `recipe`, `resource`, `skip list` or `ignore list`.
    pub role: &'static str,
    pub layer: Layer,
    /// The dotted keys it sets.
    pub keys: Vec<String>,
}

/// Every such file that the loader read, once each.
pub(super) fn sources(loaded: &Loaded, places: &Places) -> Vec<Source> {
    let own: Vec<PathBuf> = places.files().into_iter().map(|(_, file)| file).collect();
    let values = Values::from(loaded);
    let mut found: Vec<Source> = Vec::new();
    for (file, text) in loaded.read_files() {
        let known = own.contains(file) || found.iter().any(|source| source.file == *file);
        let layer = places.layer_of(file);
        let role = layer.and_then(|layer| Some((layer, role(places, layer, file)?)));
        let Some((layer, role)) = role else {
            continue;
        };
        if known || text.is_none() {
            continue;
        }
        found.push(Source {
            file: file.clone(),
            role,
            layer,
            keys: keys(&values, places, file),
        });
    }
    found.sort_by(|a, b| (a.layer, &a.file).cmp(&(b.layer, &b.file)));
    found
}

fn role(places: &Places, layer: Layer, file: &Path) -> Option<&'static str> {
    if file.ends_with(FASTIGNORE) {
        return Some("ignore list");
    }
    match files::of(&places.folder(layer)?, file)?.kind {
        Kind::Skips => Some("skip list"),
        Kind::Named(shelf, _) => Some(word(shelf)),
        Kind::Project => None,
    }
}

/// The dotted keys that the file sets, each once.
fn keys(values: &Values<'_>, places: &Places, file: &Path) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    for tree in values.levels {
        leaves(
            tree,
            &mut Vec::new(),
            &mut |names: &[&str], _, node: &Node| {
                let from = node.source.file().map(|from| places.absolute(from));
                let key = dotted(names);
                if from.as_deref() == Some(file) && !keys.contains(&key) {
                    keys.push(key);
                }
            },
        );
    }
    keys
}
