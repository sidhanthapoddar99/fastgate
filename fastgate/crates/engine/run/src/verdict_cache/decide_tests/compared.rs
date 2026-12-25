//! What the run graph would have done beside what the passes did.

use super::told::{Asks, Case};
use super::*;
use crate::session::TargetReport;
use crate::verdict_cache::check::Checks;
use fastgate_base::config_files::MAIN;
use fastgate_cache::maintenance::trim_passes;
use fastgate_cache::ordinary::VerdictNote;
use fastgate_cache::ordinary::compared::{Afterwards, Compared, Together};
use fastgate_store::run_graphs;

/// Switches the graphs of the machine of `case` off, or on again.
fn keeps_graphs(case: &Case, does: bool) {
    let config = case.checkout.home.root().join(MAIN);
    match does {
        true => fs::remove_file(config).unwrap(),
        false => fs::write(config, "run-graph: \"off\"\n").unwrap(),
    }
}

/// Pins the machine of `case` to `beside`, so passes decide and the graph only compares.
fn pin_beside(case: &Case) {
    let config = case.checkout.home.root().join(MAIN);
    fs::write(config, "run-graph: \"beside\"\n").unwrap();
}

/// Removes every pass as a clean-up for room does. Nothing ended them, so the graph still answers.
pub(super) fn lose_the_passes(case: &Case) {
    trim_passes(&case.checkout.home, &case.checkout.project, 0).unwrap();
}

/// The note of a run of `t.unit` that starts it, unless a pass answers it.
pub(super) fn run(case: &Case, asks: Asks, report: impl FnOnce() -> TargetReport) -> VerdictNote {
    let start = |run: &mut Run<'_>| {
        if run.pending.contains_key("t.unit") {
            run.mark("t.unit", Mark::Start);
        }
    };
    case.note(asks, report, start)
}

fn compared(case: &Case, asks: Asks, report: impl FnOnce() -> TargetReport) -> Compared {
    run(case, asks, report).graph.expect("a comparison")
}

fn why(compared: &Compared) -> (Together, &str) {
    (compared.result, compared.why.as_deref().unwrap_or_default())
}

/// The lines that say that a green would have been wrong.
pub(super) fn alarms(case: &Case) -> Vec<String> {
    let logs = super::graph::logs(case.checkout.dir.path()).into_iter();
    let texts = logs.map(|log| fs::read_to_string(log).unwrap());
    texts.filter(|text| text.contains("WRONG GREEN")).collect()
}

/// Each file of the only graph with its bytes, and each folder with the time of its last change.
fn bytes(case: &Case) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let kept = run_graphs::all(&case.checkout.home).unwrap().remove(0);
    let files = fs::read_dir(kept.folder).unwrap();
    let paths = files.map(|file| file.unwrap().path());
    let bytes = |path: &std::path::Path| match path.is_dir() {
        true => format!("{:?}", path.metadata().unwrap().modified()).into_bytes(),
        false => fs::read(path).unwrap(),
    };
    let mut files: Vec<_> = paths.map(|path| (path.clone(), bytes(&path))).collect();
    files.sort();
    files
}

#[test]
fn an_unchanged_run_reads_the_graph_and_writes_nothing() {
    let case = Case::new();
    run(&case, Asks::All, || case.green());
    let before = bytes(&case);
    let note = run(&case, Asks::All, || case.green());
    assert_eq!(note.state, VerdictState::Reused);
    let origin = note.origin.clone();
    let decided = fastgate_workspace::config::run_graph(case.checkout.home.root())
        == fastgate_workspace::config::keys::global::RunGraph::Decide;
    let expected = Compared {
        origin,
        decided,
        ..Compared::new(Together::BothReuse)
    };
    assert_eq!(note.graph, Some(expected));
    assert_eq!(bytes(&case), before);
}

#[test]
fn a_machine_that_keeps_no_graphs_compares_nothing() {
    let case = Case::new();
    keeps_graphs(&case, false);
    assert_eq!(run(&case, Asks::All, || case.green()).graph, None);
}

#[test]
fn both_run_what_nobody_proved() {
    let case = Case::new();
    let first = compared(&case, Asks::All, || case.green());
    assert_eq!(
        why(&first),
        (Together::BothRun, "there is no run graph yet")
    );
    case.checkout.write("read.txt", "after\n");
    let edited = compared(&case, Asks::All, || case.red());
    let none = "it holds no result of this work";
    assert_eq!(why(&edited), (Together::BothRun, none));
    let again = compared(&case, Asks::All, || case.green());
    let failed = "this work failed, or its run was lost, since its last green";
    assert_eq!(why(&again), (Together::BothRun, failed));
    let without = [first, edited, again].map(|it| (it.afterwards, it.saw, it.keys));
    assert!(without.iter().all(|it| *it == (None, Vec::new(), None)));
}

/// A build that broke off, such as one with an error of the compiler, is the most common failure.
#[test]
fn a_failure_without_a_result_is_told_from_an_attempt_that_was_stopped() {
    let case = Case::new();
    let after = |report: TargetReport| {
        let red = report.status == TargetStatus::Failed;
        let end = |run: &mut Run<'_>| {
            run.mark("t.unit", Mark::Start);
            if red {
                run.mark("t.unit", Mark::Red { since: None });
            }
        };
        case.note(Asks::All, || report, end);
        why(&compared(&case, Asks::All, || case.green()))
            .1
            .to_owned()
    };
    let stopped = after(super::graph::stopped(&case));
    assert_eq!(stopped, "no attempt of this work ended with a result");
    case.checkout.write("read.txt", "after\n");
    let mut broke = case.red();
    broke.cases.clear();
    let unsaid = "this work failed or its run was lost, and it has no result since";
    assert_eq!(after(broke), unsaid);
}

#[test]
fn a_pass_from_before_the_graph_is_one_that_only_the_passes_know() {
    let case = Case::new();
    keeps_graphs(&case, false);
    run(&case, Asks::All, || case.green());
    keeps_graphs(&case, true);
    let only = compared(&case, Asks::All, || case.green());
    let none = "there is no run graph yet";
    assert_eq!(why(&only), (Together::OnlyPassesReuse, none));
}

/// The whole target covers its parts for both.
#[test]
fn a_part_is_answered_by_the_whole_and_chosen_cases_are_not_compared() {
    // Beside-mode comparison skips chosen cases, while decide mode actively asks the graph for them.
    let case = Case::new();
    pin_beside(&case);
    run(&case, Asks::All, || case.green());
    let part = compared(&case, Asks::Package, || case.green());
    assert_eq!(part.result, Together::BothReuse);
    let chosen = compared(&case, Asks::Filter, || case.green());
    let not = "the run graph is not asked for chosen cases yet";
    assert_eq!(why(&chosen), (Together::NotCompared, not));

    let case = Case::new();
    pin_beside(&case);
    run(&case, Asks::Package, || case.green());
    let whole = compared(&case, Asks::All, || case.green());
    let other = "its result is of other packages or cases";
    assert_eq!(why(&whole), (Together::BothRun, other));
}

/// A green end of `t.unit` with one more case.
fn with_case(case: &Case, id: &str) -> TargetReport {
    let mut report = case.green();
    let mut new = report.cases[0].clone();
    new.result.id.0 = id.to_owned();
    report.cases.push(new);
    report
}

/// A test may name its cases by what it reads, such as an address with its password.
#[test]
fn a_comparison_names_no_secret() {
    // Tests beside-mode redaction of `compared.others` on the fresh run when only the graph would reuse.
    let case = Case::new();
    pin_beside(&case);
    run(&case, Asks::All, || case.green());
    lose_the_passes(&case);
    let end = || with_case(&case, "https://user:private@case.invalid");
    let note = compared(&case, Asks::All, end);
    assert_eq!(note.afterwards, Some(Afterwards::OtherCases));
    assert!(note.others[0].contains("[redacted]"), "{:?}", note.others);
    assert!(!note.others[0].contains("private"), "{:?}", note.others);
}

/// Each end of a target that the graph alone would have answered.
#[test]
fn what_only_the_graph_would_have_reused_is_laid_beside_the_fresh_run() {
    type End = fn(&Case) -> TargetReport;
    let ends: [(End, Afterwards, &[&str]); 4] = [
        (Case::green, Afterwards::Same, &[]),
        (
            |case| with_case(case, "t::new"),
            Afterwards::OtherCases,
            &["`t::new` is new"],
        ),
        (Case::red, Afterwards::WrongGreen, &[]),
        (super::graph::stopped, Afterwards::Unknown, &[]),
    ];
    for (end, afterwards, others) in ends {
        // Tests beside-mode `afterwards` verdicts laid beside the fresh run when passes alone decide.
        let case = Case::new();
        pin_beside(&case);
        let first = run(&case, Asks::All, || case.green());
        assert_eq!(first.state, VerdictState::Fresh);
        lose_the_passes(&case);
        let only = compared(&case, Asks::All, || end(&case));
        assert_eq!(only.result, Together::OnlyGraphReuses);
        assert_eq!(only.afterwards, Some(afterwards));
        assert_eq!(only.others, others);
        assert!(!only.saw.is_empty(), "a reason of the passes");
        let keys = only.keys.expect("both keys");
        assert!(keys.graph.contains_key("action") && keys.passes.contains_key("action"));
        let alarms = alarms(&case);
        assert_eq!(!alarms.is_empty(), afterwards == Afterwards::WrongGreen);
        assert!(
            alarms.iter().all(|line| line.contains("`t.unit`")),
            "{alarms:?}"
        );
    }
}

/// A red over files that moved says nothing of the green over those from before.
#[test]
fn a_red_over_files_that_moved_is_no_wrong_green() {
    // Tests beside-mode `Afterwards::Red` when passes run fresh after passes are trimmed.
    let case = Case::new();
    pin_beside(&case);
    run(&case, Asks::All, || case.green());
    lose_the_passes(&case);
    let write = |run: &mut Run<'_>| {
        run.mark("t.unit", Mark::Start);
        case.checkout.write("read.txt", "moved\n");
    };
    let note = case.note(Asks::All, || case.red(), write);
    let only = note.graph.expect("a comparison");
    assert_eq!(only.result, Together::OnlyGraphReuses);
    assert_eq!(only.afterwards, Some(Afterwards::Red));
    assert_eq!(alarms(&case), [""; 0]);
}

/// The graph's row lacks a file that the build read. The passes know it, and it changed.
#[test]
fn a_file_that_the_graph_missed_is_named_with_what_the_passes_saw() {
    // Tests beside-mode `WrongGreen` detection and alarm when passes run fresh on a file the graph missed.
    let case = Case::new();
    pin_beside(&case);
    let blind = || {
        let mut report = case.green();
        report.compiled_inputs.as_mut().unwrap().files.clear();
        report
    };
    run(&case, Asks::All, blind);
    lose_the_passes(&case);
    keeps_graphs(&case, false);
    run(&case, Asks::All, || case.green());
    pin_beside(&case);
    fs::write(&case.read, "after").unwrap();
    let only = compared(&case, Asks::All, || case.red());
    assert_eq!(only.result, Together::OnlyGraphReuses);
    let named = |saw: &String| saw.contains("read-by-the-build");
    assert!(only.saw.iter().any(named), "{:?}", only.saw);
    assert_eq!(only.afterwards, Some(Afterwards::WrongGreen));
    assert_eq!(alarms(&case).len(), 1);
}

/// A pass that is run to check it is one that the passes would have reused.
#[test]
fn a_sample_compares_both_answers_with_its_fresh_end() {
    // The one that a run draws among its matches, and each of them.
    for checks in [Checks::One(SampleRate::ALWAYS), Checks::Every] {
        let case = Case::new();
        run(&case, Asks::All, || case.green());
        let same = case.sampled(checks, || case.green());
        assert_eq!(same.state, VerdictState::Sampled);
        let same = same.graph.expect("a comparison");
        let both = (Together::BothReuse, Some(Afterwards::Same));
        assert_eq!((same.result, same.afterwards), both);
        let wrong = case.sampled(checks, || case.red());
        let wrong = wrong.graph.expect("a comparison");
        let both = (Together::BothReuse, Some(Afterwards::WrongGreen));
        assert_eq!((wrong.result, wrong.afterwards), both);
    }
}

/// The coordinator leaves what it does not reuse to a worker, which asks for it again.
#[test]
fn a_coordinator_compares_only_what_it_reuses() {
    let case = Case::new();
    run(&case, Asks::All, || case.green());
    let c = &case.checkout;
    let dir = c.claim("coordinator");
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let asked = scope(&c.loaded, (&c.home, &c.project), &dir, &languages);
    let mut coordinator = drawn_run(asked);
    coordinator.graph_leaves_misses();
    coordinator.decide_all(&c.asked(&c.names));
    let replies = coordinator.graph_replies().len();
    assert_eq!(replies, 1, "`u.unit` has no result");
    coordinator.decide_all(&c.asked(&c.names));
    let notes = coordinator.keep_reused();
    assert_eq!(notes.len(), 1);
    let compared = notes["t.unit"].graph.as_ref().expect("a comparison");
    assert_eq!(compared.result, Together::BothReuse);
}
