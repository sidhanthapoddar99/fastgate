//! Steps of a CI system, by GitHub's files.

use super::*;
use crate::language::Language::GithubActions;

const WORKFLOW: &str = ".github/workflows/ci.yml";

/// What a check of a workflow with these steps finds, by a list with this one record: each step,
/// whether it is certain, and its fix.
fn found_in(steps: &[&str], record: serde_json::Value) -> Vec<(String, bool, Option<String>)> {
    let steps: String = (steps.iter())
        .map(|step| format!("      - uses: {step}\n"))
        .collect();
    let text = format!("jobs:\n  a:\n    steps:\n{steps}");
    let project = Project::new(&[(WORKFLOW, &text)]);
    let (osv, (_keep, home)) = (Osv::new(), home());
    osv.put(GithubActions, record);
    let first = project.check(&home);
    assert_eq!(first.lockfiles[0].outcome, Outcome::NoList);
    refresh(&home, &Source::at(&osv.serve()), &[], false, When::Now).expect("a refresh");
    assert_eq!(osv.asked(), ["GitHub Actions/all.zip"]);
    let checked = project.check(&home);
    assert!(osv.asked().is_empty(), "a check never asks");
    let Outcome::Read { matches, .. } = &checked.lockfiles[0].outcome else {
        panic!("read: {checked:?}")
    };
    (matches.iter())
        .map(|m| {
            (
                format!("{}@{}", m.package, m.version),
                m.certain,
                m.fixed.clone(),
            )
        })
        .collect()
}

#[test]
fn a_step_is_held_against_the_list_by_its_repository_and_what_its_tag_can_mean() {
    let steps = [
        "Taken/Over@v45",
        "taken/over/sub@v46.0.0",
        "taken/over@v46",
        "taken/over@v46.0.1",
        "taken/over@main",
        "not/listed@main",
        "taken/over@0123456789abcdef0123456789abcdef01234567 # v44.1.0",
    ];
    let bad = record("GHSA-1", GithubActions, "taken/Over", "46.0.1", 1);
    let fix = || Some("46.0.1".to_owned());
    let expected = [
        ("Taken/Over@v45".to_owned(), true, fix()),
        ("taken/over/sub@v46.0.0".to_owned(), true, fix()),
        ("taken/over@v46".to_owned(), false, None),
        ("taken/over@main".to_owned(), false, None),
        ("taken/over@v44.1.0".to_owned(), true, fix()),
    ];
    assert_eq!(found_in(&steps, bad), expected);
}

/// A record can name a tag alone, which was bad for a time only. Nobody knows what it is now.
#[test]
fn a_record_that_names_a_moving_tag_leaves_that_tag_not_known() {
    let mut tag = record("GHSA-1", GithubActions, "taken/over", "0", 1);
    tag["affected"][0]["ranges"] = json!([]);
    tag["affected"][0]["versions"] = json!(["1"]);
    let steps = ["taken/over@v1", "taken/over@v1.0.0", "taken/over@v2"];
    let expected = [("taken/over@v1".to_owned(), false, None)];
    assert_eq!(found_in(&steps, tag), expected);
}

/// A record of the public list says "from 2.26.11 on", and only another field says where it ends.
#[test]
fn a_range_without_an_end_blames_no_version_after_the_last_one_known() {
    let mut open = record("GHSA-1", GithubActions, "scan/code", "0", 1);
    open["affected"][0]["ranges"][0]["events"] = json!([{ "introduced": "2.26.11" }]);
    open["affected"][0]["database_specific"] =
        json!({ "last_known_affected_version_range": "< 3.0.0" });
    let steps = [
        "scan/code/init@v4.39.5",
        "scan/code/init@v4",
        "scan/code@v3",
        "scan/code@v2.27.0",
    ];
    let expected = [("scan/code@v2.27.0".to_owned(), true, None)];
    assert_eq!(found_in(&steps, open), expected);
}
