//! The cases that the project's skip list leaves out of one target. A runner starts none of them
//! and reports each one it found as skipped, and this says what became of every entry.

use crate::case::{CaseId, CaseResult, Reported};
use crate::contract::Filter;
use fastgate_diag::{Diagnostic, codes::run as code};
use fastgate_workspace::config::{Run, SkipEntry};
use std::collections::BTreeMap;

/// What the skip list did in one target.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SkipList {
    /// The entries whose case is in the target and did not run.
    pub skipped: Vec<SkipEntry>,
    /// The entries whose case the target's runner did not find.
    pub unmatched: Vec<SkipEntry>,
}

/// The cases a run of `run` leaves out. The one that `filter` names runs, because a person asked
/// for it.
pub(crate) fn left_out(run: &Run, filter: Option<&Filter>) -> Vec<CaseId> {
    let asked = |case: &str| matches!(filter, Some(Filter::Case(id)) if id.0 == case);
    let cases = run.left_out().filter(|entry| !asked(&entry.case));
    cases.map(|entry| CaseId(entry.case.clone())).collect()
}

impl SkipList {
    /// What became of the entries for the cases `left_out`, by the runner's rows. A case that ran
    /// although it was to be left out is a fault, because a run must never say less than it did.
    pub(crate) fn read(
        run: &Run,
        left_out: &[CaseId],
        rows: &[CaseResult],
    ) -> (Self, Vec<Diagnostic>) {
        let (mut list, mut faults) = (Self::default(), Vec::new());
        if left_out.is_empty() {
            return (list, faults);
        }
        let mut seen: BTreeMap<&str, bool> = BTreeMap::new();
        for row in rows {
            *seen.entry(&row.id.0).or_default() |= row.reported != Reported::Skipped;
        }
        let asked = |entry: &&SkipEntry| left_out.iter().any(|id| id.0 == entry.case);
        for entry in run.left_out().filter(asked) {
            match seen.get(entry.case.as_str()) {
                None => list.unmatched.push(entry.clone()),
                Some(false) => list.skipped.push(entry.clone()),
                Some(true) => faults.push(Diagnostic::error(
                    &code::REPORT_DISAGREES,
                    format!("`{}` ran, although the skip list leaves it out", entry.case),
                )),
            }
        }
        (list, faults)
    }

    /// One warning for each entry that a run of the whole target found no case for.
    pub(crate) fn warnings(&self, target: &str) -> impl Iterator<Item = Diagnostic> {
        self.unmatched.iter().map(move |entry| {
            let why = format!(
                "the skip list names `{}`, and target `{target}` has no such case",
                entry.case
            );
            Diagnostic::warning(&code::SKIP_MATCHES_NOTHING, why)
        })
    }

    /// The same list with its texts as `shown` gives them.
    pub(crate) fn map(mut self, shown: &dyn Fn(&str) -> String) -> Self {
        for entry in self.skipped.iter_mut().chain(&mut self.unmatched) {
            entry.case = shown(&entry.case);
            entry.reason = shown(&entry.reason);
            entry.owner = entry.owner.as_deref().map(shown);
        }
        self
    }

    /// Adds the list of the part `part`, with its cases named as the whole target names them.
    pub(crate) fn add(&mut self, part: &str, list: Self) {
        let named = |mut entry: SkipEntry| {
            entry.case = crate::session::case_name(part, &entry.case);
            entry
        };
        self.skipped.extend(list.skipped.into_iter().map(named));
        self.unmatched.extend(list.unmatched.into_iter().map(named));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_workspace::config::{Find, LoadOptions, load};

    fn run(cases: &[&str]) -> Run {
        let dir = tempfile::tempdir().expect("project");
        let file = dir.path().join("fastgate.toml");
        let skip =
            |case: &&str| format!("[[skip]]\ncase = '{case}'\nreason = 'r'\nuntil = 2999-01-01\n");
        let mut text: String = cases.iter().map(skip).collect();
        text.push_str("[[skip]]\ncase = 'a over'\nreason = 'r'\nuntil = 2000-01-01\n");
        text.push_str(
            "[boundary.suite]\npaths = ['**']\n[target.t]\nboundary = 'suite'\nrunner = 'pytest'\n",
        );
        fastgate_workspace::config::migrate::write_test_project(&file, text).expect("config");
        let loaded = load(&LoadOptions::files_only(Find::File(file))).expect("loads");
        loaded.config.runs["t"].clone()
    }

    fn row(id: &str, reported: Reported) -> CaseResult {
        CaseResult::new(CaseId(id.into()), reported, None)
    }

    #[test]
    fn each_entry_is_skipped_unmatched_or_a_fault() {
        let run = run(&["a one", "a two", "a three"]);
        let out = left_out(&run, None);
        assert_eq!(out.len(), 3, "an entry that is over leaves nothing out");
        let rows = [
            row("a one", Reported::Skipped),
            row("a two", Reported::Passed),
            row("a over", Reported::Passed),
        ];
        let (list, faults) = SkipList::read(&run, &out, &rows);
        assert_eq!(list.skipped[0].case, "a one");
        assert_eq!(list.unmatched[0].case, "a three");
        assert_eq!((list.skipped.len(), list.unmatched.len()), (1, 1));
        assert_eq!(faults.len(), 1);
        assert!(
            faults[0].cause.contains("`a two` ran"),
            "{}",
            faults[0].cause
        );
    }

    #[test]
    fn the_case_a_person_names_runs_and_a_text_filter_changes_nothing() {
        let run = run(&["a one", "a two"]);
        let case = Filter::Case(CaseId("a one".into()));
        assert_eq!(left_out(&run, Some(&case)), [CaseId("a two".into())]);
        let text = Filter::Holds(vec!["one".into()]);
        assert_eq!(left_out(&run, Some(&text)).len(), 2);
    }
}
