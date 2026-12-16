//! A run's first look takes the file list its process kept from the comparison, while the index is
//! the same file. A file that came, a rule that let a file in or left one out, and an edit, each
//! between that list and the first look, never let a stored pass of a target that reads the file
//! be reused. An edit shows at the first look, which reads every listed file now. The others show
//! at the look that confirms a match, which lists the checkout again.

use super::decide_tests::{Checkout, StubRust, git};
use crate::language::Languages;
use fastgate_cache::ordinary::VerdictState;
use fastgate_workspace::git::Repo;
use std::collections::BTreeSet;

/// What a second look says when it finds a match's inputs moved since the first.
const MOVED: &str = "during the command";

/// Targets `t` and `u`, each over its own folder, committed with their passes stored. `before`
/// runs first, so a pass is stored over the checkout as it leaves it.
fn primed(before: impl FnOnce(&Checkout)) -> Checkout {
    let checkout = Checkout::new(vec!["t".into(), "u".into()], |_| "shared.txt");
    let root = &checkout.loaded.root;
    let who = ["-c", "user.name=t", "-c", "user.email=t@t.invalid"];
    git(root, &[&who[..], &["commit", "-qm", "start"]].concat());
    before(&checkout);
    checkout.prime(&checkout.names);
    checkout
}

/// The comparison of a changed-only run, which keeps its list of the checkout for the process.
fn compare(checkout: &Checkout) -> Repo {
    let repo = Repo::open_kept(&checkout.loaded.root).unwrap();
    repo.changed_tracked("HEAD", |_| false).unwrap();
    repo
}

/// The targets a new run reuses, and why each other one runs.
fn decide(checkout: &Checkout) -> (BTreeSet<String>, Vec<(String, VerdictState, String)>) {
    let lang = StubRust::default();
    let languages = Languages::new().with(&lang);
    let dir = checkout.claim("decide");
    let mut run = checkout.run(&checkout.home, &dir, &languages);
    let decided = run.decide_all(&checkout.asked(&checkout.names));
    let reused = decided.reused.into_keys().collect();
    let notes = run.decisions.into_iter();
    let notes = notes.map(|(name, (_, note))| (name, note.state, note.why));
    (reused, notes.collect())
}

/// Asserts that only `u` is reused, and that a second look turned `t` away when `second` holds.
#[track_caller]
fn only_u_reused(checkout: &Checkout, second: bool) {
    let (reused, notes) = decide(checkout);
    assert_eq!(reused, BTreeSet::from(["u".to_owned()]), "{notes:?}");
    let (_, _, why) = notes.iter().find(|(name, ..)| name == "t").unwrap();
    assert_eq!(why.contains(MOVED), second, "{notes:?}");
}

#[test]
fn a_file_that_came_after_the_comparison_keeps_its_folders_pass_from_reuse() {
    let checkout = primed(|_| {});
    let repo = compare(&checkout);
    checkout.write("t/extra.rs", "// new\n");
    let first = repo.first_candidates().unwrap();
    assert!(
        !first.contains(&"t/extra.rs".to_owned()),
        "the first look takes the old list"
    );
    only_u_reused(&checkout, true);
}

#[test]
fn a_file_an_exclude_rule_lets_in_after_the_comparison_keeps_its_folders_pass_from_reuse() {
    let exclude = |checkout: &Checkout, text: &str| {
        let path = checkout.loaded.root.join(".git/info/exclude");
        std::fs::write(path, text).unwrap();
    };
    let checkout = primed(|checkout| {
        exclude(checkout, "/t/made.rs\n");
        checkout.write("t/made.rs", "// made\n");
    });
    let repo = compare(&checkout);
    exclude(&checkout, "");
    assert!(repo.kept_listing().is_some(), "the index is the same file");
    only_u_reused(&checkout, true);
}

#[test]
fn a_file_an_ignore_rule_leaves_out_after_the_comparison_keeps_its_folders_pass_from_reuse() {
    let checkout = primed(|checkout| checkout.write("t/made.rs", "// made\n"));
    let repo = compare(&checkout);
    checkout.write(".gitignore", "/t/made.rs\n");
    let first = repo.first_candidates().unwrap();
    assert!(
        first.contains(&"t/made.rs".to_owned()),
        "the first look takes the old list"
    );
    only_u_reused(&checkout, true);
}

#[test]
fn a_tracked_file_edited_after_the_comparison_keeps_its_folders_pass_from_reuse() {
    let checkout = primed(|_| {});
    let repo = compare(&checkout);
    checkout.write("t/lib.rs", "// edited\n");
    assert!(repo.kept_listing().is_some(), "the index is the same file");
    only_u_reused(&checkout, false);
}

#[test]
fn with_nothing_changed_after_the_comparison_every_pass_is_reused() {
    let checkout = primed(|_| {});
    compare(&checkout);
    let (reused, notes) = decide(&checkout);
    assert_eq!(reused.len(), 2, "{notes:?}");
}
