use super::*;
use fastgate_workspace::config::{Find, LoadOptions, load, test_project};

const API: &str = "paths: ['**']\ncustom:\n  \
    style: { type: lint, run: ['true'] }\n  \
    shapes: { type: typecheck, run: ['true'] }\n  \
    unit: { type: test, run: ['true'] }\n  \
    slow: { type: test, run: ['true'], when: asked }\n";

/// What `fastgate run` with `words` left out, where `reached` says how many checks a change does
/// not reach.
fn told(words: &[&str], unreached: Option<(usize, usize)>) -> Option<Narrowed> {
    let dir = tempfile::tempdir().unwrap();
    test_project::write(dir.path(), &[("boundaries/api.yaml", API)]);
    let find = Find::Upward(dir.path().to_owned());
    let loaded = load(&LoadOptions::files_only(find)).unwrap();
    let words = ["fastgate", "run"].into_iter().chain(words.iter().copied());
    let mut matches = crate::frame::tree::tree()
        .try_get_matches_from(words)
        .unwrap();
    let args = matches.remove_subcommand().unwrap().1;
    let asked = Asked::of(&args, &loaded).unwrap();
    let unreached = unreached.map(|(checks, of)| Unreached { checks, of });
    Narrowed::of(&asked, &loaded, unreached)
}

#[test]
fn a_run_of_everything_left_nothing_out() {
    assert_eq!(told(&[], None), None);
    assert_eq!(told(&["--all"], None), None);
    assert_eq!(told(&["--no-cache", "--no-fail-fast"], None), None);
    // All four kinds are everything too.
    assert_eq!(told(&["--only", "lint,types,tests,checks"], None), None);
}

#[test]
fn each_way_to_narrow_a_run_says_what_it_left_out() {
    for (words, by, line) in [
        (
            &["--only", "tests"][..],
            &["only"][..],
            "not checked: lint, types and checks (--only tests)",
        ),
        (
            &["api.unit"],
            &["names"],
            "not checked: every check but api.unit",
        ),
        (
            &["api"],
            &["names"],
            "not checked: every check but those of api",
        ),
        (
            &["api", "--only", "lint,types"],
            &["names"],
            "not checked: every check but lint and types of api",
        ),
        (
            &["--filter", "total"],
            &["filter"],
            "not checked: lint, types and checks; the cases outside `--filter`",
        ),
        (
            &["api.unit", "--case", "a::b"],
            &["names", "case"],
            "not checked: every check but api.unit; the cases outside `--case`",
        ),
        (
            &["--delta", "main"],
            &["delta"],
            "not checked: what the changes since main do not reach",
        ),
    ] {
        let told = told(words, None).unwrap_or_else(|| panic!("{words:?} narrows"));
        assert_eq!(told.by, by, "{words:?}");
        assert_eq!(told.line, line, "{words:?}");
    }
}

#[test]
fn a_run_of_a_change_counts_the_checks_that_it_did_not_reach() {
    let some = told(&["--delta", "main"], Some((3, 4))).unwrap();
    assert_eq!(
        some.line,
        "not checked: 3 of 4 checks, which the changes since main do not reach"
    );
    assert_eq!(some.unreached, Some(Unreached { checks: 3, of: 4 }));
    // A change that reaches every check still leaves out cases, so the run stays marked.
    let none = told(&["--delta", "main"], Some((0, 4))).unwrap();
    assert_eq!(
        none.line,
        "not checked: what the changes since main do not reach"
    );
}

#[test]
fn the_kinds_left_out_stand_in_their_order() {
    let told = told(&["--only", "lint"], None).unwrap();
    assert_eq!(told.kinds, ["types", "tests", "checks"]);
}
