//! Whose a file of `.fastgate/` is: the checks that use it, or this checkout alone. And whether this
//! run brings values of its own.

use super::super::{Loaded, PROJECT_FOLDER};
use super::counted::Used;
use crate::config::form::files::{self, Kind, Shelf};
use crate::config::tree::Node;
use std::collections::BTreeSet;
use std::path::Path;

impl Loaded {
    /// The checks that use the boundary, the recipe or the services of the file at `path`, from the
    /// main folder. One that is gone has none. `None` for a file that can change every check.
    pub fn users_of(&self, path: &Path) -> Option<BTreeSet<&str>> {
        self.sources.as_ref()?;
        let file = files::of(Path::new(PROJECT_FOLDER), path)?;
        let Kind::Named(shelf, _) = file.kind else {
            return None;
        };
        if file.local || shelf == Shelf::Languages {
            return None;
        }
        let names = self.project.target.keys().map(String::as_str);
        let uses = |name: &&str| self.used(name).is_some_and(|used| self.uses(&used, path));
        Some(names.filter(uses).collect())
    }

    fn uses(&self, used: &Used<'_>, path: &Path) -> bool {
        let project = &self.project;
        let (boundaries, blocks) = (used.boundaries.iter(), used.blocks.iter());
        let boundaries = boundaries.filter_map(|name| project.boundary.get(name));
        let blocks = blocks.filter_map(|name| project.recipe.get(name));
        let services = used.services.iter();
        let services = services.filter_map(|name| project.resource.get(name));
        used.targets
            .values()
            .map(|at| &at.source)
            .chain(boundaries.map(|at| &at.source))
            .chain(blocks.map(|at| &at.source))
            .chain(services.map(|at| &at.source))
            .any(|source| source.file() == Some(path))
    }

    /// The files for this checkout alone, merged, in their own words.
    pub fn local(&self) -> Option<&Node> {
        self.sources.as_ref().map(|sources| &sources.levels[2])
    }

    /// Whether a variable or a flag of this run sets something in the project's config.
    pub fn is_overridden(&self) -> bool {
        let variables = self.sources.as_ref().map(|sources| &sources.levels[3]);
        let table = variables.and_then(Node::table);
        !self.options.flags.is_empty() || table.is_some_and(|table| !table.entries.is_empty())
    }
}
