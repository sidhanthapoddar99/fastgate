//! What the recipes of a group make, so a folder that is not there yet can hold its tests.

use crate::config::form::facts::{Base, Facts, Globs, own_folder};
use crate::config::form::keys::boundary::Group;
use crate::config::form::lower::lane::Lane;
use crate::config::form::lower::{Model, recipe};
use crate::init::tree::within;
use std::collections::BTreeMap;

pub(super) struct Made<'a> {
    /// The files and folders that the blocks say they write, each without its wildcards.
    written: Vec<String>,
    /// Whether one of the blocks does not say what it writes.
    silent: bool,
    facts: &'a Facts<'a>,
    /// The files of the boundary.
    own: &'a Globs,
}

impl<'a> Made<'a> {
    /// Of the blocks that a group and its boundary name, and those that they wait for.
    pub(super) fn of(model: &Model<'a>, lane: &'a Lane<'a>, group: &Group) -> Self {
        let named = lane.boundary().recipes.iter().chain(&group.recipes);
        let named = named.flat_map(|name| recipe::named(&model.form.recipes, name));
        let mut open: Vec<String> = named.map(|name| name.value).collect();
        let mut blocks = BTreeMap::new();
        while let Some(name) = open.pop() {
            if let Some((name, block)) = model.blocks.get_key_value(&name)
                && blocks.insert(name, &block.value).is_none()
            {
                open.extend(block.value.depends_on.iter().map(|at| at.value.clone()));
            }
        }
        let globs = blocks.values().flat_map(|block| &block.writes);
        let bases = globs.flat_map(|glob| Globs::new(std::iter::once(glob.value.as_str())).bases);
        Self {
            written: bases
                .map(|base| base.path)
                .filter(|path| !path.is_empty())
                .collect(),
            silent: blocks.values().any(|block| block.writes.is_empty()),
            facts: model.facts,
            own: &lane.globs,
        }
    }

    pub(super) fn holds(&self, path: &str) -> bool {
        self.written.iter().any(|made| within(path, made)) || (self.silent && self.is_new(path))
    }

    /// Whether nothing of the boundary is at `path`. It says the same before and after a recipe
    /// ran, so only a folder among the boundary's own is looked at.
    fn is_new(&self, path: &str) -> bool {
        let around = |base: &Base| within(path, &base.path) || within(&base.path, path);
        !path.split('/').all(own_folder)
            || !self.own.bases.iter().any(around)
            || !self.facts.any_file(path, &|_| true)
    }
}
