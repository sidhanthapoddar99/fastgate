//! A run that keeps to some cases of its targets, by `--filter` or `--case`.
//!
//! It looks for its passes as every run does. A pass of the whole target answers it too, for the
//! cases that the filter takes, because they passed over the same files. The runner itself says
//! which of the names in that pass its filter takes. Where the names do not tell, such as those
//! that a test makes while it runs, only a pass of the same filter answers.
//!
//! What such a run proves is stored under the filter, whatever the order of its texts. It counts
//! neither for the whole target nor for another filter. A failure ends the passes of them all.

use super::{Run, VerdictPass};
use crate::case::CaseId;
use crate::command::CommandRunner;
use crate::contract::{Filter, Grain, Runner, Schedule};
use crate::judge::driver;
use crate::language::Languages;
use crate::session::{ChosenCases, TargetReport};
use fastgate_cache::ordinary::counted::Record;
use fastgate_cache::ordinary::{CaseNames, PassCounts};
use fastgate_workspace::config::{Loaded, Run as TargetRun, RunKind};
use std::collections::BTreeMap;
use std::num::NonZeroUsize;
use std::path::Path;

/// What a reason calls the cases that the run keeps a target to.
pub(super) const CHOSEN: &str = "the chosen cases";

/// What a run keeps its targets to. The default keeps to nothing: every target runs whole.
#[derive(Debug, Default)]
pub struct Filters {
    asked: Option<Filter>,
    /// The filter that each target and part gets, or why no pass can answer for it.
    leaves: BTreeMap<String, Result<Filter, &'static str>>,
}

const NONE_OWN: &str = "none of the chosen cases is its own";
const OTHERS: &str = "two targets of the run choose other cases of it";

impl Filters {
    /// Those of a run of `targets` that keeps to `asked`.
    pub fn of(loaded: &Loaded, targets: &[String], asked: Option<&Filter>) -> Self {
        let mut leaves = BTreeMap::new();
        let Some(asked) = asked else {
            return Self::default();
        };
        let graph = &loaded.config.graph;
        let all = targets.iter().filter_map(|target| graph.leaves(target));
        for leaf in all.flatten() {
            let own = crate::session::filter_of(loaded, &leaf.id, asked);
            let own = own.map(|own| own.ordered().into_owned()).ok_or(NONE_OWN);
            let known = leaves.entry(leaf.id.run_name().to_owned());
            let known = known.or_insert_with(|| own.clone());
            if *known != own {
                *known = Err(OTHERS);
            }
        }
        Self {
            asked: Some(asked.clone()),
            leaves,
        }
    }

    /// Whether these are the filters of a run that keeps to `asked`.
    pub(crate) fn are_of(&self, asked: Option<&Filter>) -> bool {
        self.asked.as_ref() == asked
    }

    /// The filter that `target` gets, in one order whatever the person's.
    pub(super) fn on(&self, target: &str) -> Option<&Filter> {
        self.leaves.get(target)?.as_ref().ok()
    }

    /// The part of the key of `target` that says which cases its pass is of. Empty for all.
    pub(super) fn key(&self, target: &str) -> Vec<u8> {
        let filter = self.on(target);
        filter.map_or_else(Vec::new, |filter| {
            serde_json::to_vec(filter).expect("a filter is plain text")
        })
    }

    /// Why no pass can answer for what the run keeps `target` to.
    pub(super) fn refusal(&self, target: &str) -> Option<&'static str> {
        self.asked.as_ref()?;
        let own = self.leaves.get(target);
        own.map_or(Some(NONE_OWN), |own| own.as_ref().err().copied())
    }
}

/// Who says which cases of a target a filter takes.
enum Reads<'a> {
    Runner(Box<dyn Runner + 'a>),
    /// Each file is a command of its own.
    Files,
}

impl<'a> Reads<'a> {
    fn of(languages: &'a Languages<'a>, run: &'a TargetRun) -> Option<Self> {
        if let RunKind::PerFile(_) = run.kind {
            return Some(Self::Files);
        }
        let language = languages.of(run);
        let runner = language.and_then(|language| language.runner(run, Schedule::Full));
        let command = || CommandRunner::of(&run.kind).map(|runner| Box::new(runner) as _);
        runner.or_else(command).map(Self::Runner)
    }

    fn grain(&self) -> Grain {
        match self {
            Self::Runner(runner) => runner.capabilities().grain,
            Self::Files => Grain::File,
        }
    }

    /// Whether `filter` takes `case` of the target `at`, by [`Runner::recalls`].
    fn takes(
        &self,
        at: (&Path, &str),
        filter: &Filter,
        case: &CaseId,
        skipped: bool,
    ) -> Option<bool> {
        match self {
            Self::Runner(runner) => runner.recalls(at, filter, case, skipped),
            Self::Files => Some(filter.takes(Grain::File, case)),
        }
    }
}

impl Run<'_> {
    fn reads(&self, target: &str) -> Option<Reads<'_>> {
        Reads::of(self.languages, self.loaded.config.runs.get(target)?)
    }

    /// What `pass`, one of the whole of `target`, proves of the cases that the run keeps to, or
    /// `None` when it holds none of them. An error says why it does not tell.
    pub(super) fn recalled(
        &self,
        target: &str,
        pass: VerdictPass,
    ) -> Result<Option<VerdictPass>, &'static str> {
        const UNNAMED: &str = "the pass of the whole target does not hold the names of its cases";
        const UNSURE: &str = "the names in the pass of the whole target do not tell which cases \
                              the runner would take";
        let filter = self.filters.on(target).ok_or(UNSURE)?;
        let reads = self.reads(target).ok_or(UNSURE)?;
        let names = pass.names.as_ref().ok_or(UNNAMED)?;
        let names = self.store.case_names(names).ok_or(UNNAMED)?;
        let at = (self.loaded.root.as_path(), target);
        let taken = |cases: &[String], skipped| -> Result<Vec<CaseId>, &'static str> {
            let mut taken = Vec::new();
            for case in cases {
                let case = CaseId(case.clone());
                if (reads.takes(at, filter, &case, skipped)).ok_or(UNSURE)? {
                    taken.push(case);
                }
            }
            Ok(taken)
        };
        let (passed, skipped) = (taken(&names.passed, false)?, taken(&names.skipped, true)?);
        let Some(count) = NonZeroUsize::new(passed.len()) else {
            return Ok(None);
        };
        let left_over = driver::left_over(&passed, filter, reads.grain());
        let all = passed.len() + skipped.len() == names.passed.len() + names.skipped.len();
        let (counts, cases) = if all {
            (pass.counts, pass.cases)
        } else {
            let counts = PassCounts {
                passed: count,
                skipped: skipped.len(),
            };
            let passed: Vec<_> = passed.into_iter().map(|id| id.0).collect();
            (counts, self.passed_cases(&passed))
        };
        Ok(Some(VerdictPass {
            left_over: places(filter, &left_over),
            ..VerdictPass::new(pass.origin, counts, cases)
        }))
    }

    /// Adds to `pass`, which a run of `target` proved, what a later run needs of it beside its
    /// counts: for a filter the texts that took no case, and else the names of the cases.
    pub(super) fn complete(&self, target: &TargetReport, pass: &mut VerdictPass, names: CaseNames) {
        if let Some(filter) = self.filters.on(&target.name) {
            pass.left_over = places(filter, &target.unmatched);
            return;
        }
        let mut all = names.passed.iter().chain(&names.skipped);
        let hidden = all.any(|name| name.contains(fastgate_base::secret::MASK));
        // A tool's check has no cases, and two that differ in a secret alone have no names of
        // their own.
        if !hidden && !names.passed.is_empty() {
            pass.names = self.store.keep_names(names);
        }
    }

    /// Stores a pass of `target` by `publish`, with the `record` of what it counts. A pass of some
    /// cases has none, because a selection by the changed files asks for the whole target.
    pub(super) fn keep_counted<T>(
        &self,
        target: &str,
        record: Option<&Record>,
        publish: impl FnOnce() -> Option<T>,
    ) -> std::io::Result<Option<T>> {
        let place = (self.loaded.root.as_path(), target);
        match record {
            Some(record) => self.store.keep_counted(place, record, publish),
            None => Ok(publish()),
        }
    }

    /// Whether an entry of the project's skip list that `target` found no case for can be one of
    /// those that the run keeps to. A filter takes few of the entries, and the others say nothing
    /// of its cases.
    pub(super) fn missed_a_skip(&self, target: &TargetReport) -> bool {
        let missed = &target.skip_list.unmatched;
        let missed = missed.iter().map(|entry| entry.case.as_str());
        !self.left_out(&target.name, missed).is_empty()
    }

    /// Those of `entries`, cases that the skip list leaves out of `target`, that the run keeps to.
    fn left_out<'e>(&self, target: &str, entries: impl Iterator<Item = &'e str>) -> Vec<String> {
        let filter = self.filters.on(target);
        let reads = filter.and_then(|_| self.reads(target));
        let kept = |entry: &&str| {
            let Some((filter, reads)) = filter.zip(reads.as_ref()) else {
                return true;
            };
            let case = CaseId((*entry).to_owned());
            let at = (self.loaded.root.as_path(), target);
            reads.takes(at, filter, &case, true) != Some(false)
        };
        entries.filter(kept).map(str::to_owned).collect()
    }

    /// What the report of a run that keeps to some cases of `target` says of them beside the
    /// counts, when `pass` answers it. `None` for a whole target.
    pub(super) fn chosen(&self, target: &str, pass: &VerdictPass) -> Option<ChosenCases> {
        let filter = self.filters.on(target)?;
        let run = self.loaded.config.runs.get(target)?;
        let skips = crate::skips::left_out(run, Some(filter));
        let texts = filter.texts();
        let unmatched = pass.left_over.iter().filter_map(|at| texts.get(*at));
        Some(ChosenCases {
            unmatched: unmatched.cloned().collect(),
            left_out: self.left_out(target, skips.iter().map(|id| id.0.as_str())),
        })
    }
}

/// The places of `texts` among those of `filter`.
fn places(filter: &Filter, texts: &[String]) -> Vec<usize> {
    let all = filter.texts().iter().enumerate();
    let held = all.filter(|(_, text)| texts.contains(text));
    held.map(|(at, _)| at).collect()
}
