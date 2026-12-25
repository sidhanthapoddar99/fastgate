//! One shared answer for "what must have run before this check": recipe blocks (including
//! transitive `depends-on`).

use super::recipes::Block;
use super::resolve::Config;
use crate::select::Pattern;
use crate::select::chosen::taken;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::Path;

/// One prerequisite that runs before a check: a recipe block.
#[derive(Debug, Clone, Copy)]
pub struct Prerequisite<'a>(&'a Block);

/// Identifies a prerequisite block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PrerequisiteId<'a>(&'a str);

impl<'a> Prerequisite<'a> {
    /// Commands this prerequisite runs (excluding recipe cleanup).
    pub fn run_commands(self) -> Vec<&'a [String]> {
        self.0.run.iter().map(Vec::as_slice).collect()
    }

    /// Every command word this prerequisite runs, including wrappers and recipe cleanup.
    pub fn arg_words(self) -> Vec<&'a str> {
        self.0
            .wrap
            .iter()
            .chain(self.0.run.iter().flatten())
            .chain(self.0.cleanup.iter().flatten())
            .map(String::as_str)
            .collect()
    }

    /// Environment and template values owned by this prerequisite.
    pub fn env_values(self) -> Vec<&'a str> {
        self.0
            .env
            .values()
            .chain(self.0.args.values())
            .map(String::as_str)
            .collect()
    }

    /// Working directory where this prerequisite's commands start.
    pub fn cwd<'p>(self, root: &'p Path) -> Cow<'p, Path> {
        if self.0.root.is_empty() {
            Cow::Borrowed(root)
        } else {
            Cow::Owned(root.join(&self.0.root))
        }
    }

    /// Output globs this prerequisite declares it writes inside the checkout.
    pub fn made_patterns(self) -> Vec<Pattern> {
        taken(&self.0.writes).cloned().collect()
    }

    /// Input globs this prerequisite declares it reads inside the checkout.
    pub fn read_patterns(self) -> Vec<Pattern> {
        taken(&self.0.reads).cloned().collect()
    }

    /// Whether nobody can tell all the files this prerequisite reads.
    pub fn reads_unknown(self) -> bool {
        self.0.reads_unknown().is_some()
    }
}

impl Config {
    /// Fast check for whether any recipe must run before `target` (or any part of `target`).
    pub fn has_prerequisites(&self, target: &str) -> bool {
        self.execution_names(target)
            .any(|name| !self.recipes.of(name).is_empty())
    }

    /// Whether any recipe must run before `target`.
    pub fn has_prerequisites_with_above(&self, target: &str, _above: &[String]) -> bool {
        self.has_prerequisites(target)
    }

    /// Whether any recipe must run before `target` (or its `parent`, if run as a part).
    pub fn has_prerequisites_for_leaf(&self, target: &str, parent: Option<&str>) -> bool {
        self.has_prerequisites(target) || parent.is_some_and(|name| self.has_prerequisites(name))
    }

    /// Every recipe prerequisite that must have run before `target`.
    pub fn prerequisites_for<'a>(
        &'a self,
        target: &'a str,
        _above: &'a [String],
    ) -> Vec<(&'a str, Prerequisite<'a>)> {
        let blocks = self.recipes.needed([target]);
        self.recipes
            .in_order(&blocks)
            .into_iter()
            .filter_map(|name| {
                self.recipes
                    .blocks
                    .get_key_value(name)
                    .map(|(key, block)| (key.as_str(), Prerequisite(block)))
            })
            .collect()
    }

    /// Every prerequisite that must have run before `target` (for a `parts` target, includes every
    /// part's prerequisites as well).
    pub fn prerequisites<'a>(&'a self, target: &'a str) -> Vec<(&'a str, Prerequisite<'a>)> {
        let blocks = self.recipes.needed(self.execution_names(target));
        self.recipes
            .in_order(&blocks)
            .into_iter()
            .filter_map(|name| {
                self.recipes
                    .blocks
                    .get_key_value(name)
                    .map(|(key, block)| (key.as_str(), Prerequisite(block)))
            })
            .collect()
    }

    /// Names of all prerequisites that must have run before `target`, in order, deduplicated.
    pub fn prerequisite_names(&self, target: &str) -> Vec<String> {
        let mut names = Vec::new();
        for (name, _) in self.prerequisites(target) {
            if !names.iter().any(|known| known == name) {
                names.push(name.to_owned());
            }
        }
        names
    }

    /// Names of prerequisites for `(target, part)` (when `part` is `None`, covers `target` and all
    /// its parts; when `part` is `Some`, covers `target`'s and `part`'s prerequisites only).
    pub fn prerequisite_names_for(&self, target: &str, part: Option<&str>) -> Vec<String> {
        let Some(part) = part else {
            return self.prerequisite_names(target);
        };
        let blocks = self.recipes.needed([target, part]);
        self.recipes
            .in_order(&blocks)
            .into_iter()
            .map(str::to_owned)
            .collect()
    }

    /// Exact prerequisite identity set for `target` and `parents` (used to compare whether two
    /// checks agree on what must finish before they build).
    pub fn prerequisite_ids_for<'a>(
        &'a self,
        target: &'a str,
        parents: impl IntoIterator<Item = &'a str>,
    ) -> BTreeSet<PrerequisiteId<'a>> {
        let mut names: Vec<&str> = vec![target];
        names.extend(parents);
        self.recipes
            .needed(names)
            .into_iter()
            .map(PrerequisiteId)
            .collect()
    }

    /// Every recipe block declared in the project.
    pub fn all_prerequisites(&self) -> Vec<(&str, Prerequisite<'_>)> {
        self.recipes
            .blocks
            .iter()
            .map(|(name, block)| (name.as_str(), Prerequisite(block)))
            .collect()
    }

    /// Output globs declared by every prerequisite of `target`.
    pub fn made_patterns(&self, target: &str, above: &[String]) -> Vec<Pattern> {
        self.prerequisites_for(target, above)
            .into_iter()
            .flat_map(|(_, prereq)| prereq.made_patterns())
            .collect()
    }
}
