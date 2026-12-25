//! What a run starts where the machine lets the run graph decide.

mod covers;
mod order;

use super::compared::{alarms, lose_the_passes, run};
use super::told::{Asks, Case};
use super::*;
use crate::session::TargetReport;
use crate::verdict_cache::check::Checks;
use fastgate_cache::ordinary::Results;
use fastgate_cache::ordinary::compared::Together;
use fastgate_store::run_graphs;

/// Says what the graph may do on the machine of `case`.
fn switch(case: &Case, rule: &str) {
    let config = case.checkout.home.root().join("fastgate.yaml");
    fs::write(config, format!("run-graph: {rule}\n")).unwrap();
}

/// A machine whose graph decides, and which holds a green of `t.unit` that no pass knows.
fn only_the_graph() -> Case {
    let case = Case::new();
    switch(&case, "decide");
    let first = run(&case, Asks::All, || case.green());
    assert_eq!(first.state, VerdictState::Fresh);
    lose_the_passes(&case);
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
fn a_green_in_the_graph_answers_where_no_pass_does() {
    let case = only_the_graph();
    for _ in 0..2 {
        let note = run(&case, Asks::All, || case.red());
        assert_eq!(note.state, VerdictState::Reused, "{}", note.why);
        assert_eq!(note.origin.as_deref(), Some("test-run"));
        let compared = note.graph.expect("a comparison");
        assert_eq!(compared.result, Together::OnlyGraphReuses);
        assert_eq!(compared.afterwards, None, "nothing ran");
    }
    // The switch alone is the way back.
    switch(&case, "beside");
    let back = run(&case, Asks::All, || case.green());
    assert_eq!(back.state, VerdictState::Fresh);
}

#[test]
fn a_pass_that_the_graph_does_not_know_answers_nothing() {
    let case = Case::new();
    switch(&case, "off");
    run(&case, Asks::All, || case.green());
    switch(&case, "decide");
    let note = run(&case, Asks::All, || case.green());
    assert_eq!(note.state, VerdictState::Fresh);
    let why = "the run graph decides, and there is no run graph yet";
    assert!(note.why.starts_with(why), "{}", note.why);
    let compared = note.graph.expect("a comparison");
    assert_eq!(compared.result, Together::OnlyPassesReuse);
    let next = run(&case, Asks::All, || case.red());
    assert_eq!(next.state, VerdictState::Reused);
    assert_eq!(next.graph.unwrap().result, Together::BothReuse);
}

/// Each of these alone ends the green, also what the graph was not told itself.
#[test]
fn a_green_answers_only_while_nothing_changed() {
    type Change = fn(&Case);
    let changes: [(&str, Change); 7] = [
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
        ("a failure that no graph was told", |case| {
            switch(case, "off");
            red_run(case);
            switch(case, "decide");
        }),
        ("an end of all passes", |case| {
            store(case).end_all("t.unit", "another").unwrap();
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

fn store(case: &Case) -> Results {
    Results::open_verdict(&case.checkout.home, &case.checkout.project).unwrap()
}

/// A failure of a run that looked for nothing before.
fn red_run(case: &Case) {
    let c = &case.checkout;
    let dir = c.claim("red");
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let mut red = drawn_run(scope(&c.loaded, (&c.home, &c.project), &dir, &languages));
    red.part_of("red");
    let asked = c.asked(&c.names[..1]).into_iter();
    let asked = asked.map(|(name, env)| (name, env, Vec::new()));
    assert!(red.failed(asked.collect(), &BTreeSet::new(), None));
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
            store(case).end_all("t.unit", "another").unwrap();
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
    let end = || store(&case).end_all("t.unit", "another").unwrap();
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
    assert_eq!(alarms(&case), [""; 0]);
}

#[test]
fn a_green_that_a_fresh_run_contradicts_is_taken_back() {
    let case = only_the_graph();
    let every = |report: fn(&Case) -> TargetReport| case.sampled(Checks::Every, || report(&case));
    let same = every(Case::green);
    assert_eq!(same.state, VerdictState::Sampled);
    assert_eq!(same.origin.as_deref(), Some("test-run"));
    lose_the_passes(&case);
    let wrong = every(Case::red);
    assert_eq!(wrong.state, VerdictState::Sampled);
    assert_eq!(alarms(&case).len(), 1);
    let after = run(&case, Asks::All, || case.green());
    assert_eq!(after.state, VerdictState::Fresh);
    // The second time ends all reuse of the target.
    every(Case::red);
    run(&case, Asks::All, || case.green());
    let off = run(&case, Asks::All, || case.green());
    assert_eq!(off.state, VerdictState::Fresh);
    assert!(off.why.contains("30 days"), "{}", off.why);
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
        let asked = c.asked(&c.names[..1]).into_iter();
        let asked = asked.map(|(name, env)| (name, env, Vec::new()));
        last.moved(asked.collect(), None).contains_key("t.unit")
    };
    assert!(!moved("nothing"));
    // Another run of a part began meanwhile, and nobody knows its end.
    let dir = c.claim("other");
    let part = narrowed(c);
    let mut asked = scope(&c.loaded, (&c.home, &c.project), &dir, &languages);
    asked.scoped = &part;
    let mut other = drawn_run(asked);
    other.part_of("other");
    other.drawn.insert("t.unit".to_owned());
    let _ = other.decide_all(&c.asked(&c.names[..1]));
    other.graph_start("t.unit");
    assert!(!is_reused(&case, "a-new-run", || {}), "nobody knows");
    assert!(!moved("another-run"));
    fs::write(&case.read, "after").unwrap();
    assert!(moved("a-file"));
}
