//! Steps of a CI system, by GitHub's files.

use super::*;
use crate::language::Language::GithubActions;

const WORKFLOW: &str = ".github/workflows/ci.yml";
const LOCK: &str = ".github/workflows/actions.lock";

fn workflow(steps: &[&str]) -> String {
    let steps: String = (steps.iter())
        .map(|step| format!("      - uses: {step}\n"))
        .collect();
    format!("jobs:\n  a:\n    steps:\n{steps}")
}

/// A home whose list of CI steps has these records, after the project was seen once.
fn listed(project: &Project, records: Vec<serde_json::Value>) -> (tempfile::TempDir, Home, Osv) {
    let (osv, (keep, home)) = (Osv::new(), home());
    for record in records {
        osv.put(GithubActions, record);
    }
    let first = project.check(&home);
    assert!((first.lockfiles.iter()).all(|file| file.outcome == Outcome::NoList));
    refresh(&home, &Source::at(&osv.serve()), &[], false, When::Now).expect("a refresh");
    (keep, home, osv)
}

/// Each match: its name and version, whether it is certain, its fix and its lines.
fn all(checked: &Checked) -> Vec<(String, bool, Option<&str>, &[u32])> {
    let mut all = Vec::new();
    for file in &checked.lockfiles {
        let Outcome::Read { matches, .. } = &file.outcome else {
            panic!("read: {file:?}")
        };
        all.extend(matches.iter().map(|m| {
            let name = format!("{}@{}", m.package, m.version);
            (name, m.certain, m.fixed.as_deref(), &*m.named.lines)
        }));
    }
    all
}

#[test]
fn a_step_is_held_against_the_list_by_its_repository_and_what_its_tag_can_mean() {
    let text = workflow(&[
        "Taken/Over@v45",
        "taken/over/sub@v46.0.0",
        "taken/over@v46",
        "taken/over@v46.0.1",
        "taken/over@main",
        "not/listed@main",
        "taken/over@0123456789abcdef0123456789abcdef01234567 # v44.1.0",
    ]);
    let project = Project::new(&[(WORKFLOW, &text)]);
    let bad = record("GHSA-1", GithubActions, "taken/Over", "46.0.1", 1);
    let (_keep, home, osv) = listed(&project, vec![bad]);
    assert_eq!(osv.asked(), ["GitHub Actions/all.zip"]);
    let checked = project.check(&home);
    let expected: [(String, bool, Option<&str>, &[u32]); 5] = [
        ("Taken/Over@v45".into(), true, Some("v46.0.1"), &[4]),
        ("taken/over/sub@v46.0.0".into(), true, Some("v46.0.1"), &[5]),
        ("taken/over@v46".into(), false, None, &[6]),
        ("taken/over@main".into(), false, None, &[8]),
        ("taken/over@v44.1.0".into(), true, Some("v46.0.1"), &[10]),
    ];
    assert_eq!(all(&checked), expected);
    let Outcome::Read { matches, .. } = &checked.lockfiles[0].outcome else {
        panic!("read")
    };
    let loose: Vec<_> = matches.iter().map(Match::is_loose).collect();
    assert_eq!(loose, [false, false, true, true, false]);
    assert!(matches[4].named.by_comment);
    assert!(osv.asked().is_empty(), "a check never asks");
}

/// A record of the public list says "from 2.26.11 on", and only another field says where it ends.
#[test]
fn a_range_without_an_end_blames_no_version_after_the_last_one_known() {
    let mut open = record("GHSA-1", GithubActions, "scan/code", "0", 1);
    open["affected"][0]["ranges"][0]["events"] = json!([{ "introduced": "2.26.11" }]);
    open["affected"][0]["database_specific"] =
        json!({ "last_known_affected_version_range": "< 3.0.0" });
    let text = workflow(&[
        "scan/code/init@v4.39.5",
        "scan/code/init@v4",
        "scan/code@v3",
        "scan/code@v2.27.0",
    ]);
    let project = Project::new(&[(WORKFLOW, &text)]);
    let (_keep, home, _osv) = listed(&project, vec![open]);
    let checked = project.check(&home);
    let expected: [(String, bool, Option<&str>, &[u32]); 1] =
        [("scan/code@v2.27.0".into(), true, None, &[7])];
    assert_eq!(all(&checked), expected);
}

#[test]
fn the_lockfile_answers_for_its_steps_and_a_change_of_it_reads_the_workflow_again() {
    let lock = |tag: &str| {
        format!(
            "version: 'v0.0.3'\nworkflows:\n  '{WORKFLOW}': ['some/tool@v4']\ndependencies:\n  \
             'some/tool@v4': {{ ref: 'v4', uses: ['taken/over@v1'] }}\n  \
             'taken/over@v1': {{ ref: '{tag}' }}\n"
        )
    };
    let text = workflow(&["some/tool@v4", "taken/over@v2"]);
    let project = Project::new(&[(WORKFLOW, &text), (LOCK, &lock("v1.0.0"))]);
    let bad = record("GHSA-1", GithubActions, "taken/over", "2.0.0", 1);
    let (_keep, home, _osv) = listed(&project, vec![bad]);
    let first = project.check(&home);
    let paths: Vec<_> = first.lockfiles.iter().map(|file| &*file.path).collect();
    assert_eq!(paths, [LOCK, WORKFLOW], "the one that answers comes first");
    let count = |checked: &Checked, at: usize| match &checked.lockfiles[at].outcome {
        Outcome::Read { packages, .. } => *packages,
        other => panic!("read: {other:?}"),
    };
    assert_eq!((count(&first, 0), count(&first, 1)), (2, 1));
    let Outcome::Read { matches, .. } = &first.lockfiles[0].outcome else {
        panic!("read")
    };
    assert_eq!(matches[0].version, "v1.0.0");
    assert_eq!(matches[0].by.as_deref(), Some("some/tool"));

    let none = "version: 'v0.0.3'\ndependencies: {}\n";
    std::fs::write(project.root.path().join(LOCK), none).expect("written");
    let after = project.check(&home);
    assert_eq!((count(&after, 0), count(&after, 1)), (0, 2));
}

#[test]
fn what_a_workflow_takes_in_beside_its_steps_is_counted_from_the_same_bytes() {
    let text = "jobs:\n  a:\n    container: alpine:3\n    steps:\n      - run: npm i -g web\n";
    let project = Project::new(&[(WORKFLOW, text), ("Dockerfile", "FROM alpine:3\n")]);
    let (_keep, home) = home();
    let words = project.check(&home).unread.words();
    assert_eq!(words.as_deref(), Some("1 image, 1 install in scripts"));
}
