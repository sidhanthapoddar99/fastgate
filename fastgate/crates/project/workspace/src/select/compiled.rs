//! A model with every glob compiled, ready to select from. [`Compiled::new`] is the one way to get
//! one, so selection never meets a glob that was never compiled.

mod reads;

use crate::boundary::{Tracking, counts_nowhere};
use crate::select::compiled::reads::ReadsIndex;
use crate::select::leads::Leads;
use crate::select::matcher::{PatternSet, RuleMatcher};
use crate::select::model::Model;
use fastgate_diag::Diagnostic;
use std::collections::BTreeSet;
use std::sync::{Arc, OnceLock};

/// A model whose globs compiled.
#[derive(Debug, Clone)]
pub struct Compiled {
    data: Arc<CompiledModel>,
}

#[derive(Debug)]
struct CompiledModel {
    model: Arc<Model>,
    rules: RuleMatcher,
    /// Each target's `reads`, indexed for fast per-path matching.
    reads: ReadsIndex,
    ignore_untracked: PatternSet,
    /// Worked out when first asked.
    leads: OnceLock<Leads>,
}

impl Compiled {
    /// Validates the model. Every fault is returned, not only the first, so one `check` run shows
    /// all of them.
    pub fn new(model: impl Into<Arc<Model>>) -> Result<Self, Vec<Diagnostic>> {
        let model = model.into();
        let mut faults = Vec::new();
        let rules = RuleMatcher::new(&model.rules, &mut faults);
        let reads = ReadsIndex::new(&model, &mut faults);
        let ignore_untracked = PatternSet::new(
            &model.ignore_untracked,
            "`selection.ignore-untracked`",
            &mut faults,
        );
        match (rules, ignore_untracked) {
            (Some(rules), Some(ignore_untracked)) if faults.is_empty() => Ok(Self {
                data: Arc::new(CompiledModel {
                    model,
                    rules,
                    reads,
                    ignore_untracked,
                    leads: OnceLock::new(),
                }),
            }),
            _ => Err(faults),
        }
    }

    pub fn model(&self) -> &Model {
        &self.data.model
    }

    /// Whether the path counts for no boundary, whichever of them hold it.
    pub(super) fn ignores(&self, path: &str, tracking: Tracking) -> bool {
        counts_nowhere(&self.model().fastignore, path, tracking)
    }

    pub fn rules(&self) -> &RuleMatcher {
        &self.data.rules
    }

    /// What leads from a change to each target.
    pub fn leads(&self) -> &Leads {
        self.data.leads.get_or_init(|| Leads::of(self.model()))
    }

    /// The boundaries whose files count for `target`, because `uses` leads from there to it, or to a
    /// `parts` target that runs it and to none of its parts.
    pub fn boundaries(&self, target: &str) -> BTreeSet<&str> {
        let suites = self.leads().suites().iter();
        let suites = suites
            .filter(|suite| suite.runs(target))
            .map(|suite| &suite.rules);
        let rules = suites.chain(self.leads().to(target).map(|led| &led.rules));
        let boundary = |rule: &usize| self.model().rules[*rule].boundary.as_str();
        rules.flatten().map(boundary).collect()
    }

    /// The targets whose `reads` or `rewrites`, or those of a part they run, match the path or name
    /// a folder above it, each with the glob that covers it.
    pub fn readers<'a>(
        &'a self,
        path: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a crate::select::model::Pattern)> + 'a {
        self.data.reads.readers(path).into_iter()
    }

    /// Targets whose `looks` (or those of a part they run) name `path` or a folder above it.
    pub fn looks<'a>(&'a self, path: &'a str) -> Vec<(&'a str, &'a crate::select::model::Pattern)> {
        let model = self.model();
        let covers = |pattern: &crate::select::model::Pattern| {
            pattern.glob == path
                || path
                    .strip_prefix(&pattern.glob)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let mut found = Vec::new();
        for (name, target) in &model.targets {
            let parts = model
                .parts
                .get(name)
                .into_iter()
                .flatten()
                .filter_map(|part| model.targets.get(part));
            let hit = target
                .looks
                .iter()
                .chain(parts.flat_map(|part| &part.looks))
                .find(|pattern| covers(pattern));
            if let Some(pattern) = hit {
                found.push((name.as_str(), pattern));
            }
        }
        found
    }

    /// Every target `reads` glob or `rewrites` file that matches the path: the target and the
    /// index in its [`inputs`](crate::select::model::Target::inputs).
    pub fn read_hits<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (&'a str, usize)> + 'a {
        self.data.reads.read_hits(path).into_iter()
    }

    /// True when an untracked path never counts as changed.
    pub fn ignores_untracked(&self, path: &str) -> bool {
        self.data.ignore_untracked.is_match(path)
    }
}

/// Every bad glob in the model. Empty when the model is valid.
pub fn validate(model: &Model) -> Vec<Diagnostic> {
    Compiled::new(model.clone()).err().unwrap_or_default()
}
