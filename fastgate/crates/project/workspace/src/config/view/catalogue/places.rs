//! The files of each layer, and which one of them holds a key.

use super::Layer;
use crate::config::load::{self, FASTIGNORE, LOCAL_FOLDER, LoadOptions, PROJECT_FOLDER};
use crate::config::view::files::address::Address;
use crate::config::view::files::shape;
use crate::config::view::schema::{self, File};
use fastgate_base::config_files::MAIN;
use std::path::{Path, PathBuf};

/// What a schema calls the part of a path that the author of a file picks.
const NAME: &str = "<name>";

/// Where the home and the project keep their files.
#[derive(Debug, Clone)]
pub(super) struct Places {
    pub(super) home: Option<PathBuf>,
    pub(super) root: Option<PathBuf>,
}

impl Places {
    pub(super) fn new(options: &LoadOptions) -> Self {
        Self {
            home: options.home.clone(),
            root: load::find(&options.find).ok().map(|(root, _)| root),
        }
    }

    /// The folder that holds every file of the layer.
    pub(super) fn folder(&self, layer: Layer) -> Option<PathBuf> {
        let project = |folder: &str| self.root.as_ref().map(|root| root.join(folder));
        match layer {
            Layer::Global => self.home.clone(),
            Layer::Project => project(PROJECT_FOLDER),
            Layer::Local => project(LOCAL_FOLDER),
        }
    }

    /// The file of each layer for the settings of the whole project.
    pub(super) fn files(&self) -> Vec<(Layer, PathBuf)> {
        let file = |layer| Some((layer, self.folder(layer)?.join(MAIN)));
        Layer::ALL.into_iter().filter_map(file).collect()
    }

    /// Every file that the home takes.
    pub(super) fn home_files(&self) -> Vec<PathBuf> {
        let kinds = File::ALL.into_iter().filter(|kind| of_home(*kind));
        let names = kinds.map(|kind| inside(kind, ""));
        let files = names.filter_map(|name| Some(self.home.as_ref()?.join(name)));
        files.collect()
    }

    /// The file of `layer` that takes the key at `at`, and its kind. `None` when none may hold it.
    pub(super) fn holder(&self, layer: Layer, at: &Address) -> Option<(File, PathBuf)> {
        let kind = kind(layer, at)?;
        let name = at.path[..at.outside].last();
        let name = name.map_or("", |step| step.name.as_str());
        Some((kind, self.folder(layer)?.join(inside(kind, name))))
    }

    /// The layer that a file belongs to; `None` for any other file.
    pub(super) fn layer_of(&self, file: &Path) -> Option<Layer> {
        let ignored = self.root.as_ref().map(|root| root.join(FASTIGNORE));
        if ignored.as_deref() == Some(file) {
            return Some(Layer::Project);
        }
        // The local folder lies in the project's.
        let mut layers = [Layer::Local, Layer::Project, Layer::Global].into_iter();
        layers.find(|layer| {
            let folder = self.folder(*layer);
            folder.is_some_and(|folder| file.starts_with(folder))
        })
    }

    /// The path of a source, which names a file of the project from its root.
    pub(super) fn absolute(&self, file: &Path) -> PathBuf {
        match &self.root {
            Some(root) => root.join(file),
            None => file.to_owned(),
        }
    }
}

/// The kind of file in which `layer` keeps the key at `at`.
pub(super) fn kind(layer: Layer, at: &Address) -> Option<File> {
    let first = at.path.first().map(|step| step.name.as_str());
    if layer == Layer::Local && matches!(first, Some("rules" | "secrets")) {
        return None;
    }
    let mut kinds = at.files.iter().copied();
    kinds.find(|kind| {
        of_home(*kind) == (layer == Layer::Global)
            && shape::find(schema::of(*kind), at.inside()).is_ok()
    })
}

fn of_home(kind: File) -> bool {
    matches!(kind, File::Home | File::HomeRust)
}

/// The path of a file of this kind inside the folder of its layer.
fn inside(kind: File, name: &str) -> String {
    let path = kind.path().trim_start_matches("~/");
    let path = path.trim_start_matches(PROJECT_FOLDER);
    path.trim_start_matches('/').replace(NAME, name)
}
