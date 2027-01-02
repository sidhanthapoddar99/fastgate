//! What a check that a tool makes writes into the run graph.

use super::graph::Held;
use super::told::Case;
use super::*;
use crate::language::PassInputs;
use crate::verdict_cache::{Check, Checked, Coverage};
use fastgate_cache::declared::Opens;
use fastgate_graph::{Print, RunGraph, State, Work};

/// `t.unit` as a check, whose tool reads each file of the checkout.
pub(super) fn check(case: &mut Case) -> BTreeMap<String, Check> {
    let runs = &mut case.checkout.loaded.config.runs;
    let run = runs.get_mut("t.unit").unwrap();
    run.kind = RunKind::Command {
        argv: vec!["cargo".into()],
        junit: false,
        parallel: None,
    };
    let check = Check {
        failed: run.clone(),
        inputs: PassInputs::default(),
        opens: Opens {
            every: true,
            ..Opens::default()
        },
        over: None,
    };
    BTreeMap::from([("t.unit".to_owned(), check)])
}

/// A run in which the check ends as `checked` says, and what the graph holds of its work then.
pub(super) fn ran(
    case: &Case,
    (id, checks): (&str, &BTreeMap<String, Check>),
    checked: Checked,
) -> (VerdictNote, Option<Work>) {
    let c = &case.checkout;
    let (dir, languages) = (c.claim(id), Languages::new());
    let mut run = c.run(&c.home, &dir, &languages).with_checks(checks.clone());
    run.part_of(id);
    let _ = run.decide_all(&c.asked(&c.names[..1]));
    let work: Option<Print> = run.pending.get("t.unit").map(|pending| {
        let work = run.graph_work("t.unit", &pending.choice);
        work.print()
    });
    run.mark("t.unit", Mark::Start);
    if checked.status == TargetStatus::Failed {
        run.mark_red("t.unit");
    }
    let ran = BTreeMap::from([("t.unit".to_owned(), checked)]);
    let note = run
        .finish_checks(ran, Ok(()))
        .notes
        .remove("t.unit")
        .unwrap();
    let known = work.and_then(|work| {
        let mut found = Held::of(case).unwrap().graph.find(&[work]).unwrap();
        found.remove(0)
    });
    (note, known)
}

pub(super) fn covered(files: &[&str]) -> Option<Coverage> {
    Some(Coverage {
        findings: false,
        files: fastgate_cache::graph::CheckFiles {
            covered: files.iter().map(|file| (*file).to_owned()).collect(),
            ..Default::default()
        },
        read: BTreeSet::new(),
        built: None,
    })
}

/// A person reads the findings again, so it leaves no pass, although it says all that it covered.
#[test]
fn a_check_that_found_something_leaves_a_red_with_the_files_that_it_covered() {
    let mut case = Case::new();
    let checks = check(&mut case);
    let red = Checked {
        status: TargetStatus::Failed,
        coverage: covered(&["read.txt", "t/lib.rs"]),
    };
    let (note, known) = ran(&case, ("one", &checks), red);
    assert_eq!(note.told.graph, Some(Ok(())));
    assert!(note.told.kept.is_some_and(|kept| kept.is_err()));
    assert!(note.told.evidence.is_some());
    let known = known.expect("a work");
    assert!(known.proofs.is_empty() && known.open.is_empty());
    let last = known.last.expect("a result").outcome;
    assert_eq!(last.state, State::Red);
    let found = last.found.expect("a list");
    assert!(found.complete);
    let mut held = Held::of(&case).unwrap();
    let reads = held.texts(last.reads);
    for (role, end) in [(2, "bin/cargo"), (6, "files")] {
        let is = |(own, text): &(u8, String)| *own == role && text.ends_with(end);
        assert!(reads.iter().any(is), "{end} as {role}: {reads:?}");
    }
    let files = [(35, "read.txt".to_owned()), (35, "t/lib.rs".to_owned())];
    assert_eq!(held.texts(found.names), files);

    let green = Checked {
        status: TargetStatus::Passed,
        coverage: covered(&["read.txt", "t/lib.rs"]),
    };
    let (note, known) = ran(&case, ("two", &checks), green);
    assert_eq!(note.state, VerdictState::Fresh, "the red left no pass");
    assert_eq!(known.expect("a work").proofs.len(), 1);
}

/// A build that failed read more than it says, and what nobody knows is no row.
#[test]
fn a_check_whose_tool_broke_off_is_a_failure_without_a_row() {
    let mut case = Case::new();
    let checks = check(&mut case);
    let broke = Checked {
        status: TargetStatus::Failed,
        coverage: None,
    };
    let (note, known) = ran(&case, ("one", &checks), broke);
    let why = note.told.graph.expect("a graph").unwrap_err();
    assert_eq!(why, "its report does not name all that it rests on");
    let known = known.expect("a work");
    assert!(known.last.is_none() && known.last_red > Default::default());
    // Nor is one that read a file which no key holds.
    let mut beside = covered(&["read.txt"]).unwrap();
    beside.read.insert(case.read.display().to_string());
    let beside = Checked {
        status: TargetStatus::Failed,
        coverage: Some(beside),
    };
    let (note, _) = ran(&case, ("two", &checks), beside);
    let why = note.told.graph.expect("a graph").unwrap_err();
    assert!(why.contains("read-by-the-build"), "{why}");
}

#[test]
fn a_changed_files_pass_writes_no_whole_check_record_even_when_reused() {
    let mut case = Case::new();
    let mut checks = check(&mut case);
    checks.get_mut("t.unit").unwrap().over = Some(BTreeSet::from(["t/lib.rs".into()]));
    let green = Checked {
        status: TargetStatus::Passed,
        coverage: covered(&["t/lib.rs"]),
    };
    let (_, known) = ran(&case, ("one", &checks), green);
    assert_eq!(known.expect("a work").proofs.len(), 1);
    let c = &case.checkout;
    let (dir, languages) = (c.claim("two"), Languages::new());
    let mut run = c.run(&c.home, &dir, &languages).with_checks(checks);
    run.part_of("two");
    let counted = |run: &Run<'_>| run.store.counted(&c.loaded.root, "t.unit").is_some();
    assert!(!counted(&run), "storing the changed files alone");
    let answer = run.decide_all(&c.asked(&c.names[..1]));
    assert!(answer.reused.contains_key("t.unit"));
    assert!(!counted(&run), "reusing the changed files alone");
}
