//! What a run writes into the run graph beside its passes.

use super::told::{Asks, Case};
use super::*;
use crate::session::TargetReport;
use crate::verdict_cache::Mark;
use fastgate_base::config_files::MAIN;
use fastgate_cache::ordinary::Results;
use fastgate_diag::Diagnostic;
use fastgate_diag::codes::run::{TARGET_FAILED, UNJUDGED};
use fastgate_graph::{Entry, Graph, NameSet, Print, Proof, RunGraph, State};
use fastgate_store::run_graphs;
use fastgate_workspace::config::keys::target::CacheInputs;

/// Lets the machine of `case` keep no run graphs.
fn off(case: &Case) {
    let config = case.checkout.home.root().join(MAIN);
    fs::write(config, "run-graph: \"off\"\n").unwrap();
}

/// Lets `t.unit` start and end as `report` says, in a run that `asks`. Gives what became of its row.
fn ran(case: &Case, asks: Asks, report: impl FnOnce() -> TargetReport) -> Result<(), String> {
    let start = |run: &mut Run<'_>| {
        run.mark("t.unit", Mark::Start);
    };
    let (_, told) = case.told(asks, report, start);
    told.graph.expect("a machine that keeps graphs")
}

/// What the only graph of the machine holds.
pub(super) struct Held {
    pub(super) graph: Graph,
    folder: std::path::PathBuf,
}

impl Held {
    pub(super) fn of(case: &Case) -> Option<Self> {
        Self::at(&case.checkout.home)
    }

    pub(super) fn at(home: &fastgate_store::Home) -> Option<Self> {
        let mut all = run_graphs::all(home).unwrap();
        let kept = all.pop()?;
        assert!(all.is_empty(), "one project has one graph");
        let graph = Graph::open(&kept.folder).unwrap();
        Some(Self {
            graph,
            folder: kept.folder,
        })
    }

    /// The names in `set`, each with its role.
    pub(super) fn texts(&mut self, set: NameSet) -> Vec<(u8, String)> {
        let entries: Vec<Entry> = self.graph.entries(set).unwrap();
        let text = |entry: Entry| {
            let (_, text) = self.graph.text(entry.name).unwrap();
            (entry.role, String::from_utf8(text).unwrap())
        };
        entries.into_iter().map(text).collect()
    }
}

/// The work of `t.unit` as the files are now. It ends the passes, so that the look finds none.
fn work_of(case: &Case) -> Print {
    let store = Results::open_verdict(&case.checkout.home, &case.checkout.project).unwrap();
    store.end_all("t.unit", "the test").unwrap();
    let mut print = None;
    let look = |run: &mut Run<'_>| {
        let pending = &run.pending["t.unit"];
        print = Some(run.graph_work("t.unit", &pending.choice).print());
    };
    let _ = case.told(Asks::Package, || stopped(case), look);
    print.expect("a look")
}

pub(super) fn stopped(case: &Case) -> TargetReport {
    let mut report = case.green();
    report.status = TargetStatus::NotRun;
    report.cases.clear();
    report
}

fn answers(case: &Case) -> Vec<Proof> {
    let work = work_of(case);
    let found = Held::of(case).unwrap().graph.find(&[work]).unwrap();
    let work = found.into_iter().next().unwrap();
    work.map_or_else(Vec::new, |work| work.answers(None).to_vec())
}

#[test]
fn a_machine_that_keeps_no_graphs_gets_none() {
    let case = Case::new();
    off(&case);
    let start = |run: &mut Run<'_>| {
        run.mark("t.unit", Mark::Start);
    };
    let (_, told) = case.told(Asks::All, || case.green(), start);
    assert_eq!(told.graph, None);
    assert!(Held::of(&case).is_none());
}

#[test]
fn a_run_that_its_passes_answer_makes_no_graph() {
    // Tests that beside mode creates no graph folder when old passes already answer the run.
    let case = Case::new();
    off(&case);
    let _ = case.ended(Asks::All, case.green());
    fs::write(
        case.checkout.home.root().join(MAIN),
        "run-graph: \"beside\"\n",
    )
    .unwrap();
    let (state, told) = case.ended(Asks::All, case.green());
    assert_eq!((state, told.graph), (VerdictState::Reused, None));
    assert!(Held::of(&case).is_none());
}

#[test]
fn a_green_run_leaves_a_row_with_all_that_it_rests_on() {
    let case = Case::new();
    assert_eq!(ran(&case, Asks::All, || case.green()), Ok(()));
    let answers = answers(&case);
    let [proof] = &answers[..] else {
        panic!("one result: {answers:?}");
    };
    let outcome = &proof.outcome;
    assert_eq!(outcome.state, State::Green);
    assert_ne!(
        outcome.tied,
        Print::ABSENT,
        "its build read a file beside the checkout"
    );
    let mut held = Held::of(&case).unwrap();
    let reads = held.texts(outcome.reads);
    let has = |role, end: &str| {
        let is = |(own, text): &(u8, String)| *own == role && text.ends_with(end);
        assert!(reads.iter().any(is), "{end} as {role}: {reads:?}");
    };
    has(2, "bin/cargo");
    has(6, "ignored files");
    has(16, "read-by-the-build");
    let config = |(own, _): &(u8, String)| *own == 1;
    assert!(
        !reads.iter().any(config),
        "its values are in the work, so no file of it counts: {reads:?}"
    );
    let found = outcome.found.expect("a list");
    assert!(found.complete);
    assert_eq!(held.texts(found.names), [(32, "t.unit::ok".to_owned())]);
    assert!(!held.folder.join("run-graph.log").exists());
}

/// The work is one whatever is asked of it, and a result for some cases is none for all.
#[test]
fn what_was_asked_stands_beside_the_work() {
    let case = Case::new();
    for asks in [Asks::Filter, Asks::Package, Asks::All] {
        assert_eq!(ran(&case, asks, || case.green()), Ok(()));
    }
    let answers = answers(&case);
    let asked: BTreeSet<_> = answers.iter().map(|proof| proof.outcome.asked).collect();
    assert_eq!((answers.len(), asked.len()), (3, 3));
}

#[test]
fn a_failure_ends_what_was_green_before() {
    let case = Case::new();
    assert_eq!(ran(&case, Asks::Package, || case.green()), Ok(()));
    assert_eq!(ran(&case, Asks::Filter, || case.red()), Ok(()));
    assert!(answers(&case).is_empty());
    let flaky = || {
        let mut report = case.green();
        report.cases[0].result.retries = Some(1);
        report
    };
    assert_eq!(ran(&case, Asks::Package, || case.green()), Ok(()));
    assert_eq!(answers(&case).len(), 1);
    assert_eq!(ran(&case, Asks::All, flaky), Ok(()));
    assert!(answers(&case).is_empty(), "red once is red");
}

/// Each way in which a run knows of a failure ends what was green before, also where the run made no
/// row of it.
#[test]
fn every_mark_of_a_failure_reaches_the_graph() {
    type Way = fn(&Case, &mut Run<'_>);
    let ways: [(&str, Way); 5] = [
        ("a case failed while the target ran", |_, run| {
            run.tells_red("t.unit").expect("a graph").tell();
        }),
        ("a red end", |_, run| {
            run.mark("t.unit", Mark::Red { since: None });
        }),
        ("a red end over unknown files", |_, run| {
            run.mark_red_unknown("t.unit");
        }),
        ("a run that looked for no pass", |case, run| {
            let asked = case.checkout.asked(&case.checkout.names[..1]);
            run.failed(&asked, &BTreeSet::new(), None);
        }),
        ("files that nothing keys any more", |_, run| {
            run.failed(&[], &BTreeSet::from(["t.unit".to_owned()]), None);
        }),
    ];
    for (what, way) in ways {
        let case = Case::new();
        assert_eq!(ran(&case, Asks::Package, || case.green()), Ok(()));
        assert_eq!(answers(&case).len(), 1, "{what}");
        let _ = case.told(Asks::All, || stopped(&case), |run| way(&case, run));
        assert!(answers(&case).is_empty(), "{what}");
    }
}

/// A test wrote its own input before it failed. So the next run, over the new text, must not find
/// the green one from before either.
#[test]
fn a_failure_counts_for_the_files_as_they_are_at_its_end_too() {
    let case = Case::new();
    case.checkout.write("read.txt", "after\n");
    assert_eq!(ran(&case, Asks::Package, || case.green()), Ok(()));
    case.checkout.write("read.txt", "before\n");
    let write = |run: &mut Run<'_>| {
        run.mark("t.unit", Mark::Start);
        case.checkout.write("read.txt", "after\n");
    };
    let (_, told) = case.told(Asks::All, || case.red(), write);
    assert!(
        told.graph.expect("a graph").is_err(),
        "nobody knows what it ran on"
    );
    assert!(answers(&case).is_empty());
}

/// A field that is not known gives no row, and the reason says which one.
#[test]
fn a_run_that_does_not_know_a_field_writes_no_row_and_says_why() {
    let case = Case::new();
    let unbuilt = || {
        let mut report = case.red();
        let why = Diagnostic::error(&TARGET_FAILED, "the doctests do not build");
        report.diagnostics.push(why);
        report
    };
    let why = ran(&case, Asks::All, unbuilt).unwrap_err();
    assert_eq!(why, "its report does not name all that it rests on");
    let moved = |run: &mut Run<'_>| {
        run.mark("t.unit", Mark::Start);
        case.checkout.write("read.txt", "moved\n");
    };
    let (_, told) = case.told(Asks::All, || case.green(), moved);
    let why = told.graph.expect("a graph").unwrap_err();
    assert!(why.contains("read.txt"), "{why}");
    let (_, told) = case.told(Asks::All, || case.green(), |_| {});
    let why = told.graph.expect("a graph").unwrap_err();
    assert_eq!(why, "the run graph does not know its start");
    assert!(answers(&case).is_empty());
}

#[test]
fn a_target_that_always_runs_has_no_row_and_no_green_from_before() {
    let mut case = Case::new();
    assert_eq!(ran(&case, Asks::Package, || case.green()), Ok(()));
    let work = work_of(&case);
    let project = &mut case.checkout.loaded.project;
    let target = project.target.get_mut("t.unit").unwrap();
    target.value.cache_inputs = CacheInputs::Never;
    let red = |run: &mut Run<'_>| {
        run.mark("t.unit", Mark::Start);
        run.mark("t.unit", Mark::Red { since: None });
    };
    let (_, told) = case.told(Asks::All, || case.red(), red);
    let why = told.graph.expect("a graph").unwrap_err();
    assert_eq!(why, "nothing vouches for what the target reads");
    let found = Held::of(&case).unwrap().graph.find(&[work]).unwrap();
    assert!(found[0].as_ref().expect("known").proofs.is_empty());
}

/// The run ends as it would without a graph, and one line in its folder says what went wrong.
#[test]
fn a_graph_that_can_not_be_made_costs_one_line() {
    // Tests that beside mode still reuses old passes and logs once when the graph folder cannot be created.
    let case = Case::new();
    let home = case.checkout.home.root();
    fs::write(home.join(MAIN), "run-graph: \"beside\"\n").unwrap();
    fs::write(
        case.checkout.home.path(fastgate_store::Area::RunGraphs),
        "a file",
    )
    .unwrap();
    let why = ran(&case, Asks::All, || case.green()).unwrap_err();
    let (state, _) = case.ended(Asks::All, case.green());
    assert_eq!(state, VerdictState::Reused, "the pass was stored");
    let logs: Vec<_> = logs(case.checkout.dir.path());
    let [log] = &logs[..] else {
        panic!("one log: {logs:?} beside {}", home.display());
    };
    assert_eq!(fs::read_to_string(log).unwrap(), format!("{why}\n"));
}

/// A process that is left can still change what a test rests on, so nobody knows what this green is of.
#[test]
fn a_run_that_left_a_process_behind_writes_no_row() {
    let case = Case::new();
    let left = Diagnostic::error(&UNJUDGED, "a process is left");
    case.says.set(vec![left]);
    let why = ran(&case, Asks::All, || case.green()).unwrap_err();
    assert_eq!(why, "the run did not retire cleanly");
    assert!(answers(&case).is_empty());
    assert_eq!(ran(&case, Asks::All, || case.green()), Ok(()));
    assert_eq!(answers(&case).len(), 1);
}

/// Every log of trouble below `folder`.
pub(super) fn logs(folder: &Path) -> Vec<std::path::PathBuf> {
    let entries = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path());
    let of = |path: std::path::PathBuf| match path.is_dir() && !path.is_symlink() {
        true => logs(&path),
        false if path.ends_with("run-graph.log") => vec![path],
        false => Vec::new(),
    };
    entries.flat_map(of).collect()
}
