//! A model with every glob compiled, ready to select from. [`Compiled::new`] is the one way to get
//! one, so selection never meets a glob that was never compiled.

mod database;

use crate::boundary::{Tracking, counts_nowhere};
use crate::select::leads::Leads;
use crate::select::matcher::{PatternSet, RuleMatcher};
use crate::select::model::Model;
use fastgate_diag::Diagnostic;
use std::collections::{BTreeMap, BTreeSet};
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
    /// Each target's `reads`, for the targets that have any.
    reads: BTreeMap<String, PatternSet>,
    /// Each test database that a target names, by name, with the targets that name it.
    databases: BTreeMap<String, (database::Matcher, Vec<String>)>,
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
        let reads = reads(&model, &mut faults);
        let ignore_untracked = PatternSet::new(
            &model.ignore_untracked,
            "`selection.ignore-untracked`",
            &mut faults,
        );
        match (rules, ignore_untracked) {
            (Some(rules), Some(ignore_untracked)) if faults.is_empty() => Ok(Self {
                data: Arc::new(CompiledModel {
                    databases: database::matchers(&model),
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
        self.data
            .reads
            .iter()
            .filter_map(move |(name, set)| set.first_covering(path).map(|p| (name.as_str(), p)))
    }

    /// The targets whose test database the path builds or serves, each with the database's name
    /// and the input or command word that matched.
    pub fn database_readers<'a>(
        &'a self,
        path: &'a str,
    ) -> impl Iterator<Item = (&'a str, &'a str, &'a crate::select::model::Pattern)> + 'a {
        self.data
            .databases
            .iter()
            .flat_map(move |(name, (matcher, targets))| {
                let hit = matcher.first_match(path);
                let targets = hit.map_or(&[][..], |_| targets.as_slice());
                targets
                    .iter()
                    .filter_map(move |target| Some((target.as_str(), name.as_str(), hit?)))
            })
    }

    /// The input or command word of the target's test database that matches the path, when the
    /// target names a database and one does.
    pub fn database_read(
        &self,
        target: &str,
        path: &str,
    ) -> Option<&crate::select::model::Pattern> {
        let name = self.data.model.targets.get(target)?.database.as_ref()?;
        self.data.databases.get(name)?.0.first_match(path)
    }

    /// Every target `reads` glob or `rewrites` file that matches the path: the target and the
    /// index in its [`inputs`](crate::select::model::Target::inputs).
    pub fn read_hits<'a>(&'a self, path: &'a str) -> impl Iterator<Item = (&'a str, usize)> + 'a {
        self.data.reads.iter().flat_map(move |(name, set)| {
            set.matching(path)
                .into_iter()
                .map(move |i| (name.as_str(), i))
        })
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

/// What each target and its parts read, for the targets that read anything.
fn reads(model: &Model, faults: &mut Vec<Diagnostic>) -> BTreeMap<String, PatternSet> {
    let mut reads = BTreeMap::new();
    for (name, target) in &model.targets {
        let what = format!("the `reads` of target `{name}`");
        let parts = model.parts.get(name).into_iter().flatten();
        let parts = parts.filter_map(|part| model.targets.get(part));
        let inputs = target.inputs().chain(parts.flat_map(|part| part.inputs()));
        let inputs: Vec<_> = inputs.cloned().collect();
        if let Some(set) = PatternSet::new(&inputs, &what, faults)
            && !set.is_empty()
        {
            reads.insert(name.clone(), set);
        }
    }
    reads
}
