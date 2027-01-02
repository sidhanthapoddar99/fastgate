//! Reuse and confirmation of verified results.

mod covers;

use super::told::{Asks, Case};
use super::*;
use crate::session::TargetReport;
use crate::verdict_cache::check::Checks;
use fastgate_cache::ordinary::VerdictNote;
use fastgate_store::run_graphs;

/// The note of a run of `t.unit` that starts it, unless a pass answers it.
pub(super) fn run(case: &Case, asks: Asks, report: impl FnOnce() -> TargetReport) -> VerdictNote {
    let start = |run: &mut Run<'_>| {
        if run.pending.contains_key("t.unit") {
            run.mark("t.unit", Mark::Start);
        }
    };
    case.note(asks, report, start)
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
    assert_eq!(bytes(&case), before);
}

fn only_the_graph() -> Case {
    let case = Case::new();
    let first = run(&case, Asks::All, || case.green());
    assert_eq!(first.state, VerdictState::Fresh);
    case
}

/// Decides `t.unit` in the run `id`, in which `between` happens before the second look. Says whether `t.unit`
/// is reused.
fn is_reused(case: &Case, id: &str, between: impl FnOnce()) -> bool {
    let c = &case.checkout;
    let dir = c.claim(id);
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let mut look = drawn_run(scope(&c.loaded, (&c.home, &c.project), &dir, &languages));
    look.part_of(id);
    let decided = look.decide_all_with(&c.asked(&c.names[..1]), between);
    decided.reused.contains_key("t.unit")
}

#[test]
fn a_green_in_the_graph_answers_twice() {
    let case = only_the_graph();
    for _ in 0..2 {
        let note = run(&case, Asks::All, || case.red());
        assert_eq!(note.state, VerdictState::Reused, "{}", note.why);
        assert_eq!(note.origin.as_deref(), Some("test-run"));
    }
}

/// Each of these alone ends the green, also what the graph was not told itself.
#[test]
fn a_green_answers_only_while_nothing_changed() {
    type Change = fn(&Case);
    let changes: [(&str, Change); 6] = [
        ("a file of its key", |case| {
            case.checkout.write("read.txt", "after\n");
        }),
        ("a file beside its key", |case| {
            fs::write(&case.read, "after").unwrap();
        }),
        ("a file beside its key that is gone", |case| {
            fs::remove_file(&case.read).unwrap();
        }),
        ("a failure of the same work", |case| {
            red_run(case);
        }),
        ("an end of all passes", |case| {
            withdraw(case);
        }),
        ("a graph that nobody can read", |case| {
            let kept = run_graphs::all(&case.checkout.home).unwrap().remove(0);
            for file in fs::read_dir(kept.folder).unwrap() {
                let file = file.unwrap().path();
                if file.is_file() {
                    fs::write(file, "no graph at all").unwrap();
                }
            }
        }),
    ];
    for (what, change) in changes {
        let case = only_the_graph();
        assert!(is_reused(&case, "before", || {}), "before {what}");
        change(&case);
        assert!(!is_reused(&case, "after", || {}), "{what}");
    }
}

fn withdraw(case: &Case) {
    let c = &case.checkout;
    let names = BTreeSet::from(["t.unit".to_owned()]);
    assert!(fastgate_cache::graph::withdraw_everywhere(
        &c.home, &c.project, &names
    ));
}

/// A failure of a run that looked for nothing before.
fn red_run(case: &Case) {
    let c = &case.checkout;
    let dir = c.claim("red");
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let mut red = drawn_run(scope(&c.loaded, (&c.home, &c.project), &dir, &languages));
    red.part_of("red");
    assert!(red.failed(&c.asked(&c.names[..1]), &BTreeSet::new(), None));
}

#[test]
fn what_changes_between_the_two_looks_ends_the_answer() {
    type Change = fn(&Case);
    let changes: [(&str, Change); 3] = [
        ("a file of its key", |case| {
            case.checkout.write("read.txt", "after\n");
        }),
        ("a file beside its key", |case| {
            fs::write(&case.read, "after").unwrap();
        }),
        ("a failure of another run", |case| {
            withdraw(case);
        }),
    ];
    for (what, change) in changes {
        let case = only_the_graph();
        assert!(!is_reused(&case, "a-look", || change(&case)), "{what}");
    }
}

/// The run was told of a green, then the green was refused, and then it was red. The graph would not
/// have answered.
#[test]
fn an_answer_that_was_refused_is_no_wrong_green() {
    let case = only_the_graph();
    let c = &case.checkout;
    let dir = c.claim("refused");
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let mut refused = drawn_run(scope(&c.loaded, (&c.home, &c.project), &dir, &languages));
    refused.part_of("refused");
    let end = || withdraw(&case);
    refused.decide_all_with(&c.asked(&c.names[..1]), end);
    refused.mark("t.unit", Mark::Start);
    let report = crate::session::Report {
        targets: vec![case.red()],
        ..passing_report(&["t.unit"])
    };
    let note = refused
        .finish(&report, Ok(()))
        .notes
        .remove("t.unit")
        .unwrap();
    assert_eq!(note.state, VerdictState::Fresh);
}

#[test]
fn a_green_that_a_fresh_run_contradicts_is_taken_back() {
    let case = only_the_graph();
    let every = |report: fn(&Case) -> TargetReport| case.sampled(Checks::Every, || report(&case));
    let same = every(Case::green);
    assert_eq!(same.state, VerdictState::Sampled);
    assert_eq!(same.origin.as_deref(), Some("test-run"));
    let wrong = every(Case::red);
    assert_eq!(wrong.state, VerdictState::Sampled);
    let after = run(&case, Asks::All, || case.green());
    assert_eq!(after.state, VerdictState::Fresh);
    // The second time ends all reuse of the target.
    every(Case::red);
    run(&case, Asks::All, || case.green());
    let off = run(&case, Asks::All, || case.green());
    assert_eq!(off.state, VerdictState::Fresh);
    assert!(off.why.contains("30 days"), "{}", off.why);
}

fn beside_part(c: &Checkout, during: impl FnOnce()) {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = c.claim("other");
    let part = narrowed(c);
    let mut asked = scope(&c.loaded, (&c.home, &c.project), &dir, &languages);
    asked.scoped = &part;
    let mut other = drawn_run(asked);
    other.part_of("other");
    other.drawn.insert("t.unit".to_owned());
    other.decide_all(&c.asked(&c.names[..1]));
    other.graph_start("t.unit");
    during();
}

/// Starting a part leaves the whole pass intact. It cannot be reused while
/// the part is open, but a sample drawn earlier must still check it.
#[test]
fn a_drawn_whole_check_keeps_its_comparison_while_a_part_runs() {
    let case = only_the_graph();
    let c = &case.checkout;
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let checking = c.claim("checking");
    let mut check = drawn_run(scope(
        &c.loaded,
        (&c.home, &c.project),
        &checking,
        &languages,
    ));
    check.part_of("checking");
    check.sample(&BTreeSet::from(["t.unit".to_owned()]));

    beside_part(c, || {
        assert!(!is_reused(&case, "ordinary", || {}));
        let decided = check.decide_all(&c.asked(&c.names[..1]));
        assert!(decided.reused.is_empty());
        assert!(decided.sampled.contains("t.unit"));
        let pass = check.pending["t.unit"].choice.sampled.as_ref().unwrap();
        assert_eq!(pass.origin, "test-run");
    });
}

/// The look at the end of a run asks whether what answered at its start still stands.
#[test]
fn a_run_ends_with_the_answer_that_it_began_with() {
    let case = only_the_graph();
    let c = &case.checkout;
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let moved = |id: &str| {
        let dir = c.claim(id);
        let mut last = drawn_run(scope(&c.loaded, (&c.home, &c.project), &dir, &languages));
        last.part_of(id);
        last.moved(c.asked(&c.names[..1]), None)
            .contains_key("t.unit")
    };
    assert!(!moved("nothing"));
    beside_part(c, || {
        assert!(!is_reused(&case, "a-new-run", || {}), "nobody knows");
        assert!(!moved("another-run"));
        fs::write(&case.read, "after").unwrap();
        assert!(moved("a-file"));
    });
}
