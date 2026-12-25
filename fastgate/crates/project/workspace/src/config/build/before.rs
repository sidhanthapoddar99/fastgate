//! One shared answer for "what must have run before this check": new-form recipe blocks (including
//! transitive `depends-on`) and, in the old form, `[step.*]` steps.

use super::recipes::Block;
use super::resolve::Config;
use super::runs::Step;
use crate::select::Pattern;
use crate::select::chosen::taken;
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::Path;

/// One prerequisite that runs before a check: a new-form recipe block or an old-form step.
#[derive(Debug, Clone, Copy)]
pub enum Prerequisite<'a> {
    Step(&'a Step),
    Recipe(&'a Block),
}

/// Identifies a prerequisite without colliding between old-form steps and new-form recipes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum PrerequisiteId<'a> {
    Step(&'a str),
    Recipe(&'a str),
}

impl<'a> Prerequisite<'a> {
    /// Commands this prerequisite runs (excluding recipe cleanup).
    pub fn run_commands(self) -> Vec<&'a [String]> {
        match self {
            Self::Step(step) => vec![step.argv.as_slice()],
            Self::Recipe(block) => block.run.iter().map(Vec::as_slice).collect(),
        }
    }

    /// Every command word this prerequisite runs, including wrappers and recipe cleanup.
    pub fn arg_words(self) -> Vec<&'a str> {
        match self {
            Self::Step(step) => step
                .wrap
                .iter()
                .chain(&step.argv)
                .map(String::as_str)
                .collect(),
            Self::Recipe(block) => block
                .wrap
                .iter()
                .chain(block.run.iter().flatten())
                .chain(block.cleanup.iter().flatten())
                .map(String::as_str)
                .collect(),
        }
    }

    /// Environment and template values owned by this prerequisite.
    pub fn env_values(self) -> Vec<&'a str> {
        match self {
            Self::Step(step) => step.env.values().map(String::as_str).collect(),
            Self::Recipe(block) => block
                .env
                .values()
                .chain(block.args.values())
                .map(String::as_str)
                .collect(),
        }
    }

    /// Working directory where this prerequisite's commands start.
    pub fn cwd<'p>(self, root: &'p Path) -> Cow<'p, Path> {
        match self {
            Self::Step(_) => Cow::Borrowed(root),
            Self::Recipe(block) if block.root.is_empty() => Cow::Borrowed(root),
            Self::Recipe(block) => Cow::Owned(root.join(&block.root)),
        }
    }

    /// Output globs this prerequisite declares it writes inside the checkout.
    pub fn made_patterns(self) -> Vec<Pattern> {
        match self {
            Self::Step(step) => step
                .outputs
                .iter()
                .map(|path| Pattern {
                    glob: path.glob.clone(),
                    source: path.source.clone(),
                })
                .collect(),
            Self::Recipe(block) => taken(&block.writes).cloned().collect(),
        }
    }

    /// Input globs this prerequisite declares it reads inside the checkout.
    pub fn read_patterns(self) -> Vec<Pattern> {
        match self {
            Self::Step(step) => step
                .inputs
                .iter()
                .map(|path| Pattern {
                    glob: path.glob.clone(),
                    source: path.source.clone(),
                })
                .collect(),
            Self::Recipe(block) => taken(&block.reads).cloned().collect(),
        }
    }

    /// Whether nobody can tell all the files this prerequisite reads.
    pub fn reads_unknown(self) -> bool {
        match self {
            Self::Step(step) => step.inputs.is_empty(),
            Self::Recipe(block) => block.reads_unknown().is_some(),
        }
    }
}

impl Config {
    /// Fast check for whether any step or recipe must run before `target` (or any part of `target`).
    pub fn has_prerequisites(&self, target: &str) -> bool {
        self.execution_names(target).any(|name| {
            self.runs.get(name).is_some_and(|run| !run.needs.is_empty())
                || !self.recipes.of(name).is_empty()
        })
    }

    /// Whether any step or recipe must run before `target`, including old-form parent `above` steps.
    pub fn has_prerequisites_with_above(&self, target: &str, above: &[String]) -> bool {
        !above.is_empty() || self.has_prerequisites(target)
    }

    /// Whether any step or recipe must run before `target` (or its `parent`, if run as a part).
    pub fn has_prerequisites_for_leaf(&self, target: &str, parent: Option<&str>) -> bool {
        self.has_prerequisites(target) || parent.is_some_and(|name| self.has_prerequisites(name))
    }

    /// Every prerequisite (old-form `above` + `run.needs` steps, and new-form `recipes.needed`)
    /// that must have run before `target`.
    pub fn prerequisites_for<'a>(
        &'a self,
        target: &'a str,
        above: &'a [String],
    ) -> Vec<(&'a str, Prerequisite<'a>)> {
        let mut out = Vec::new();
        let mut seen_steps = BTreeSet::new();
        let own = self
            .runs
            .get(target)
            .map(|run| run.needs.as_slice())
            .unwrap_or(&[]);
        for name in above.iter().chain(own) {
            if let Some((key, step)) = self.steps.get_key_value(name.as_str())
                && seen_steps.insert(key.as_str())
            {
                out.push((key.as_str(), Prerequisite::Step(step)));
            }
        }
        let blocks = self.recipes.needed([target]);
        for name in self.recipes.in_order(&blocks) {
            if let Some((key, block)) = self.recipes.blocks.get_key_value(name) {
                out.push((key.as_str(), Prerequisite::Recipe(block)));
            }
        }
        out
    }

    /// Every prerequisite that must have run before `target` (for a `parts` target, includes every
    /// part's prerequisites as well).
    pub fn prerequisites<'a>(&'a self, target: &'a str) -> Vec<(&'a str, Prerequisite<'a>)> {
        let mut out = Vec::new();
        let mut seen_steps = BTreeSet::new();
        for name in self.graph.steps(target) {
            if let Some((key, step)) = self.steps.get_key_value(name.as_str())
                && seen_steps.insert(key.as_str())
            {
                out.push((key.as_str(), Prerequisite::Step(step)));
            }
        }
        let blocks = self.recipes.needed(self.execution_names(target));
        for name in self.recipes.in_order(&blocks) {
            if let Some((key, block)) = self.recipes.blocks.get_key_value(name) {
                out.push((key.as_str(), Prerequisite::Recipe(block)));
            }
        }
        out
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
        let mut names = Vec::new();
        let push = |names: &mut Vec<String>, item: &str| {
            if !names.iter().any(|known| known == item) {
                names.push(item.to_owned());
            }
        };
        for owner in [target, part] {
            if let Some(run) = self.runs.get(owner) {
                for step in &run.needs {
                    push(&mut names, step);
                }
            }
        }
        let blocks = self.recipes.needed([target, part]);
        for block in self.recipes.in_order(&blocks) {
            push(&mut names, block);
        }
        names
    }

    /// Exact prerequisite identity set for `target` and `parents` (used to compare whether two
    /// checks agree on what must finish before they build).
    pub fn prerequisite_ids_for<'a>(
        &'a self,
        target: &'a str,
        parents: impl IntoIterator<Item = &'a str>,
    ) -> BTreeSet<PrerequisiteId<'a>> {
        let mut ids = BTreeSet::new();
        let mut names: Vec<&str> = vec![target];
        names.extend(parents);
        for name in &names {
            if let Some(run) = self.runs.get(*name) {
                ids.extend(run.needs.iter().map(|s| PrerequisiteId::Step(s.as_str())));
            }
        }
        for block in self.recipes.needed(names) {
            ids.insert(PrerequisiteId::Recipe(block));
        }
        ids
    }

    /// Every step and recipe block declared in the project.
    pub fn all_prerequisites(&self) -> Vec<(&str, Prerequisite<'_>)> {
        let steps = self
            .steps
            .iter()
            .map(|(name, step)| (name.as_str(), Prerequisite::Step(step)));
        let recipes = self
            .recipes
            .blocks
            .iter()
            .map(|(name, block)| (name.as_str(), Prerequisite::Recipe(block)));
        steps.chain(recipes).collect()
    }

    /// Output globs declared by every prerequisite of `target` (including `above`).
    pub fn made_patterns(&self, target: &str, above: &[String]) -> Vec<Pattern> {
        self.prerequisites_for(target, above)
            .into_iter()
            .flat_map(|(_, prereq)| prereq.made_patterns())
            .collect()
    }
}
