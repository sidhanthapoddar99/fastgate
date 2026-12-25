//! The files of a checkout, as a run and a look outside a run see them, to find settings in.

use super::texts::{Own, Texts};
use crate::verdict_cache::reach::Checkout;
use fastgate_base::path::slashes;
use fastgate_base::sync::lock;
use fastgate_cache::files::Files;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The files of a checkout, for somebody who looks for a few of them by their names.
pub(in crate::verdict_cache) trait Listed: Sync {
    fn root(&self) -> &Path;

    /// The path of every file with a name that `takes` accepts, from the checkout's top. Every
    /// target of one `tool` asks the same, so the list is searched once for all of them.
    fn named(&self, tool: &'static str, takes: &dyn Fn(&str) -> bool) -> Arc<[String]>;

    /// Every place that the texts of `own` name.
    fn places(&self, own: &Own<'_>) -> Arc<BTreeSet<PathBuf>> {
        own.read(self.root())
    }
}

/// A look of a run, with the texts that the run read before.
pub(in crate::verdict_cache) struct Seen<'a> {
    pub(in crate::verdict_cache) files: &'a Files,
    pub(in crate::verdict_cache) texts: &'a Texts,
}

impl Listed for Seen<'_> {
    fn root(&self) -> &Path {
        self.files.root()
    }

    fn named(&self, tool: &'static str, takes: &dyn Fn(&str) -> bool) -> Arc<[String]> {
        self.files.named(tool, takes)
    }

    fn places(&self, own: &Own<'_>) -> Arc<BTreeSet<PathBuf>> {
        self.texts.of(self.files, own)
    }
}

type PlacesKey = (&'static str, PathBuf, Vec<String>);
type Places = Arc<BTreeSet<PathBuf>>;

/// A look outside a run, with what each tool found in it.
pub(super) struct Searched<'a> {
    checkout: &'a dyn Checkout,
    found: Mutex<BTreeMap<&'static str, Arc<[String]>>>,
    places: Mutex<BTreeMap<PlacesKey, Places>>,
}

impl<'a> Searched<'a> {
    pub(super) fn of(checkout: &'a dyn Checkout) -> Self {
        Self {
            checkout,
            found: Mutex::default(),
            places: Mutex::default(),
        }
    }
}

impl Listed for Searched<'_> {
    fn root(&self) -> &Path {
        self.checkout.root()
    }

    fn named(&self, tool: &'static str, takes: &dyn Fn(&str) -> bool) -> Arc<[String]> {
        let name = |path: &Path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(takes)
        };
        let search = || {
            let own = self.checkout.paths().filter(|path| name(path));
            own.filter_map(slashes).collect()
        };
        Arc::clone(lock(&self.found).entry(tool).or_insert_with(search))
    }

    fn places(&self, own: &Own<'_>) -> Arc<BTreeSet<PathBuf>> {
        let key = (own.tool, own.cwd.to_owned(), own.settings.to_vec());
        if let Some(cached) = lock(&self.places).get(&key) {
            return Arc::clone(cached);
        }
        let found = own.read(self.root());
        lock(&self.places).insert(key, Arc::clone(&found));
        found
    }
}
