//! A file that a recipe made while the gate ran.

use super::judge::{Judge, Named};
use crate::frame::spec::Failure;
use fastgate_workspace::select::chosen::taken;
use std::collections::BTreeSet;

impl Judge<'_> {
    /// Whether a recipe writes the file.
    pub(super) fn comes_from_a_recipe(&self, named: &Named<'_>) -> Result<bool, Failure> {
        let recipes = &self.whose.inputs.loaded.config.recipes;
        self.written_by(recipes.blocks.keys().map(String::as_str), named)
    }

    /// Whether a recipe writes the file and each of `parts` reads it as it is now: the part waits
    /// for that recipe, which runs once in a gate, or has yet to begin.
    pub(super) fn read_after_its_recipe(
        &self,
        unit: &str,
        parts: &BTreeSet<String>,
        named: &Named<'_>,
    ) -> Result<bool, Failure> {
        let config = &self.whose.inputs.loaded.config;
        let recipes = &config.recipes;
        if parts.is_empty() {
            // Commands on the check rung are selected only after the tests, so they are not in
            // `ahead` yet; one that waits for the recipe reads the file after it ran.
            let on_check = config
                .model
                .targets
                .get(unit)
                .is_some_and(|target| target.rung == fastgate_workspace::select::Rung::Check);
            return Ok(on_check && self.written_by(recipes.needed([unit]), named)?);
        }
        for part in parts
            .iter()
            .filter(|part| !self.ground.ahead.contains(*part))
        {
            if !self.written_by(recipes.needed([part.as_str()]), named)? {
                return Ok(false);
            }
        }
        self.comes_from_a_recipe(named)
    }

    fn written_by<'b>(
        &self,
        blocks: impl IntoIterator<Item = &'b str>,
        named: &Named<'_>,
    ) -> Result<bool, Failure> {
        let recipes = &self.whose.inputs.loaded.config.recipes;
        let writes = blocks
            .into_iter()
            .flat_map(|name| taken(&recipes.blocks[name].writes));
        let globs: Vec<_> = writes.cloned().collect();
        Ok(!globs.is_empty() && self.within(&globs)?(&self.path(named)))
    }
}
