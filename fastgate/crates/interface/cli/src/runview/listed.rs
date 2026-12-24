//! Which cases each target of a run had, and which of them it did not prove. A run that was
//! stopped, or that kept to some cases, says it too, though the history keeps no row of it.

use crate::frame::events::seen::{CaseSeen, Outcome};
use fastgate_analytics::commands::{Listed, case_mark};
use fastgate_run::case::CaseId;
use fastgate_run::session::{PartReport, Report, TargetReport};
use fastgate_run::verdict::{CaseStatus, Judged, TargetStatus};
use std::collections::{BTreeMap, BTreeSet};

/// The cases of one target, or of one part of it. They travel in a worker's packet, where a mark is
/// a fraction of a name.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Cases {
    target: String,
    part: Option<String>,
    whole: bool,
    all: BTreeSet<u64>,
    unproved: BTreeSet<u64>,
}

/// Those of every target and part that ran and whose cases are known. One that an earlier pass
/// answered has the cases of the run that the pass is from.
pub(crate) fn of(report: &Report) -> Vec<Cases> {
    let mut found = Vec::new();
    for target in &report.targets {
        let stop = report.stopped.as_ref().filter(|s| s.target == target.name);
        let left = stop.map(|stop| stop.not_run.as_deref());
        if target.parts.is_empty() {
            let ran = target.reused.is_none();
            found.extend(
                ran.then(|| cases(target, None, target.status, left))
                    .flatten(),
            );
        }
        for part in &target.parts {
            if let PartReport::Result {
                name,
                status,
                reused: None,
                ..
            } = part
            {
                found.extend(cases(target, Some(name), *status, left));
            }
        }
    }
    found
}

/// `left`: what the run left out when this target stopped it, and `None` in that when nobody could
/// list it.
fn cases(
    target: &TargetReport,
    part: Option<&str>,
    status: TargetStatus,
    left: Option<Option<&[CaseId]>>,
) -> Option<Cases> {
    // A part's own name for a case is the one it has when the part runs by itself.
    let own = |id: &CaseId| match part {
        Some(part) => {
            let own = id.0.strip_prefix(part)?.strip_prefix("::")?;
            Some(case_mark(own))
        }
        None => Some(case_mark(&id.0)),
    };
    let proved = |case: &Judged| {
        let first = case.result.earlier.is_empty();
        case.status == CaseStatus::Passed && first && !case.result.rested
    };
    let (mut all, mut unproved) = (BTreeSet::new(), BTreeSet::new());
    for case in &target.cases {
        let Some(mark) = own(&case.result.id) else {
            continue;
        };
        all.insert(mark);
        if !proved(case) {
            unproved.insert(mark);
        }
    }
    let unrun: Vec<u64> = (left.flatten().unwrap_or_default().iter())
        .filter_map(own)
        .collect();
    unproved.extend(unrun.iter().filter(|mark| !all.contains(mark)));
    all.extend(unrun);
    let whole = match status {
        TargetStatus::Passed | TargetStatus::NoTests => true,
        // A build that failed listed nothing.
        TargetStatus::Failed => left != Some(None) && !all.is_empty(),
        TargetStatus::NotRun => false,
    };
    (whole || !all.is_empty()).then(|| Cases {
        target: target.name.clone(),
        part: part.map(str::to_owned),
        whole,
        all,
        unproved,
    })
}

impl Cases {
    /// As the store keeps them, for the run `id` that ended at `ended_ms`.
    pub(crate) fn kept(self, (project, id): (&str, &str), ended_ms: i64) -> Listed {
        Listed {
            project: project.to_owned(),
            run: id.to_owned(),
            target: self.target,
            part: self.part,
            ended_ms,
            whole: self.whole,
            cases: self.all,
            unproved: self.unproved,
        }
    }

    pub(crate) fn is_of(&self, listed: &Listed) -> bool {
        self.target == listed.target && self.part == listed.part
    }
}

/// A target's name and the part of it.
type Of = (String, Option<String>);

/// The cases that were seen to end while a run went on. They stand for the targets that no report
/// speaks of, because a worker that is stopped sends none.
#[derive(Debug, Clone, Default)]
pub(crate) struct Ended {
    cases: BTreeMap<Of, Cases>,
    /// The first red case of each, in milliseconds since the Unix epoch.
    first_red: BTreeMap<Of, u64>,
}

impl Ended {
    pub(crate) fn saw(&mut self, case: &CaseSeen, now_ms: u64) {
        let of = || (case.target.clone(), case.part.clone());
        let cases = self.cases.entry(of()).or_insert_with(|| Cases {
            target: case.target.clone(),
            part: case.part.clone(),
            whole: false,
            all: BTreeSet::new(),
            unproved: BTreeSet::new(),
        });
        let mark = case_mark(&case.case);
        cases.all.insert(mark);
        if case.outcome != Outcome::Passed {
            cases.unproved.insert(mark);
        }
        if case.outcome.failed() {
            self.first_red.entry(of()).or_insert(now_ms);
        }
    }

    pub(crate) fn cases(self) -> impl Iterator<Item = Cases> {
        self.cases.into_values()
    }

    pub(crate) fn first_red_ms(&self, target: &str, part: Option<&str>) -> Option<u64> {
        let of = (target.to_owned(), part.map(str::to_owned));
        self.first_red.get(&of).copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_run::session::{Stopped, TargetCompletion};
    use fastgate_run::{CaseResult, Reported};

    fn judged(name: &str, status: CaseStatus) -> Judged {
        let reported = match status {
            CaseStatus::Passed => Reported::Passed,
            _ => Reported::Failed,
        };
        Judged {
            case_key: None,
            result: CaseResult::new(CaseId(name.into()), reported, None),
            status,
            why: None,
        }
    }

    fn target(status: TargetStatus, cases: Vec<Judged>) -> TargetReport {
        TargetReport {
            cases,
            ..TargetReport::unmeasured("t", status, "/l".into(), "a test")
        }
    }

    fn stopped(not_run: Option<Vec<CaseId>>) -> Option<Stopped> {
        Some(Stopped {
            target: "t".into(),
            target_completion: TargetCompletion::Stopped,
            first_case: None,
            neighbourhood: Vec::new(),
            not_run,
            untouched_targets: Vec::new(),
            untouched_parts: Vec::new(),
        })
    }

    fn marks(names: &[&str]) -> BTreeSet<u64> {
        names.iter().map(|name| case_mark(name)).collect()
    }

    fn listed(target: TargetReport, stopped: Option<Stopped>) -> Vec<Cases> {
        of(&Report {
            targets: vec![target],
            stopped,
            ..Report::default()
        })
    }

    #[test]
    fn a_case_is_proved_by_a_pass_at_its_first_try_alone() {
        let mut retried = judged("retried", CaseStatus::Passed);
        retried.result.earlier.push(None);
        let mut rested = judged("rested", CaseStatus::Passed);
        rested.result.rested = true;
        let cases = vec![
            judged("green", CaseStatus::Passed),
            judged("red", CaseStatus::Failed),
            retried,
            rested,
        ];
        let [found] = &listed(target(TargetStatus::Failed, cases), None)[..] else {
            panic!("one target");
        };
        assert_eq!(found.all, marks(&["green", "red", "retried", "rested"]));
        assert_eq!(found.unproved, marks(&["red", "retried", "rested"]));
        assert!(found.whole);
    }

    #[test]
    fn what_was_seen_to_end_is_never_a_whole_list_and_a_red_case_stays_unproved() {
        let mut ended = Ended::default();
        let mut saw = |part: Option<&str>, name: &str, outcome, now_ms| {
            let case = CaseSeen {
                target: "t".into(),
                part: part.map(str::to_owned),
                case: name.into(),
                outcome,
                ms: None,
                failure: None,
            };
            ended.saw(&case, now_ms);
        };
        saw(Some("one"), "green", Outcome::Passed, 10);
        saw(Some("one"), "red", Outcome::Failed, 20);
        saw(Some("one"), "red", Outcome::Passed, 30);
        saw(Some("one"), "late", Outcome::TimedOut, 40);
        saw(Some("two"), "left", Outcome::Skipped, 50);
        assert_eq!(ended.first_red_ms("t", Some("one")), Some(20));
        assert_eq!(ended.first_red_ms("t", Some("two")), None);
        let [one, two] = &ended.cases().collect::<Vec<_>>()[..] else {
            panic!("two parts");
        };
        assert_eq!(one.all, marks(&["green", "red", "late"]));
        assert_eq!(one.unproved, marks(&["red", "late"]));
        assert_eq!(two.unproved, marks(&["left"]));
        assert!(!one.whole && !two.whole);
    }

    #[test]
    fn a_stopped_run_lists_what_it_left_out_or_says_that_it_does_not_know() {
        let red = || {
            let cases = vec![judged("red", CaseStatus::Failed)];
            target(TargetStatus::Failed, cases)
        };
        let left = vec![CaseId("later".into())];
        let known = listed(red(), stopped(Some(left)));
        assert_eq!(known[0].all, marks(&["red", "later"]));
        assert_eq!(known[0].unproved, marks(&["red", "later"]));
        assert!(known[0].whole);
        assert!(!listed(red(), stopped(None))[0].whole);
        let broken = target(TargetStatus::Failed, Vec::new());
        assert_eq!(listed(broken, None), [], "no build, no list");
    }

    #[test]
    fn a_part_lists_its_cases_by_the_names_it_has_alone() {
        let part = |name: &str, reused| PartReport::Result {
            name: name.into(),
            status: TargetStatus::Passed,
            tool: None,
            log: "/l".into(),
            wall: std::time::Duration::ZERO,
            filterable: true,
            skipped: 0,
            reason: None,
            reused,
            build_mode: None,
            first_red_ms: None,
        };
        let reused = fastgate_run::session::ReusedPass {
            origin: "r".into(),
            passed: 3,
            after_steps: None,
            chosen: None,
        };
        let mut split = target(
            TargetStatus::Passed,
            vec![
                judged("one::a", CaseStatus::Passed),
                judged("onerous::b", CaseStatus::Passed),
            ],
        );
        split.parts = vec![
            part("one", None),
            part("onerous", None),
            part("old", Some(Box::new(reused))),
        ];
        let found = listed(split, None);
        let parts: Vec<_> = found.iter().map(|c| (c.part.as_deref(), &c.all)).collect();
        assert_eq!(
            parts,
            [
                (Some("one"), &marks(&["a"])),
                (Some("onerous"), &marks(&["b"])),
            ]
        );
    }
}
