//! Which earlier decision a target's key is compared with, and with which of its keys.

use super::*;
use crate::ordinary::{KeyedRun, SharedParts, VerdictScope, facts, tests::Fixture};
use std::ffi::OsString;
use std::time::{Duration, SystemTime};

#[test]
fn every_fact_names_the_change_during_a_command_and_between_runs() {
    let store = &Fixture::new().store;
    let check = |name: &str, word: &str| check_fact(store, name, word, word);
    for &(name, word) in facts::NAMED {
        assert!(!word.is_empty() && word != "toolchain", "{name}");
        check(name, word);
    }
    check(&facts::recipe("copy"), "recipe copy");
    check(&facts::resource("db"), "resource db");
    check(&facts::image("docker", "db:1"), "the image `db:1`");
    check(&facts::data_names("src"), "the names in `data-names`");
    for name in [facts::MISE, facts::MISE_TOOLS] {
        check_fact(store, name, name, "toolchain");
    }
    for name in ["build targets", "group targets"] {
        let during = "the packages or their test targets";
        check_fact(store, name, during, "toolchain");
    }
    for name in [
        "rustc",
        "cargo",
        "container clients",
        "fresh runner results",
        "command GOFLAGS",
        "packages of the system's Python",
        "installed packages",
        "version manager bin",
        "settings in cfg",
        "packages of venv",
        "go",
        "node_modules",
        "unknown /private/path",
    ] {
        check_fact(store, name, "the toolchain", "toolchain");
    }
}

fn check_fact(store: &Results, name: &str, during: &str, between: &str) {
    let [old, new] = ["one", "two"].map(|value| {
        let mut list = vec![(name.to_owned(), value.to_owned())];
        if name == facts::ABSENT || name == facts::data_names("src") {
            list.push((name.to_owned(), "unchanged".to_owned()));
        }
        list
    });
    assert_eq!(facts::changed(&old, &new), during, "{name}");
    let root = Path::new("/repo");
    let scope = VerdictScope {
        root,
        common_git_dir: root,
        project_prefix: "",
    };
    let key = |facts| {
        store.verdict_key(
            scope,
            "t",
            KeyedRun {
                facts,
                ..Default::default()
            },
        )
    };
    let first = key(&old);
    let prior = Retained {
        parts: Some(first.parts),
        facts: (!first.facts.is_empty()).then_some(first.facts),
        ..Default::default()
    };
    let diff = prior.changes(&[&key(&new)]);
    assert_eq!(diff.parts, [between], "{name}");
}

/// The keys of `t` in an environment with one `VAR`, one for each of `builds`.
fn keys<const N: usize>(store: &Results, value: &str, builds: [&str; N]) -> [VerdictKey; N] {
    let environment = [(OsString::from("VAR"), OsString::from(value))];
    let root = Path::new("/repo");
    let scope = VerdictScope {
        root,
        common_git_dir: root,
        project_prefix: "",
    };
    let shared = SharedParts {
        environment: &environment,
        inputs: &[],
        whole: None,
        facts: &[],
    };
    let hashed = store.keyed_inputs(scope, shared);
    builds.map(|build| hashed.key("t", &[build.into()], &[], &[]))
}

/// A run that keeps to some cases asks another question of a target that did not change.
#[test]
fn another_filter_has_passes_of_its_own_and_is_no_change() {
    let fixture = Fixture::new();
    let (store, root) = (&fixture.store, fixture.root.path());
    let scope = VerdictScope {
        root,
        common_git_dir: root,
        project_prefix: "",
    };
    let shared = SharedParts {
        environment: &[],
        inputs: &[],
        whole: None,
        facts: &[],
    };
    let hashed = store.keyed_inputs(scope, shared);
    let [whole, a, b] = [&b""[..], b"a", b"b"].map(|chosen| hashed.key("t", &[], &[], chosen));
    let selectors: BTreeSet<_> = [&whole, &a, &b].map(|key| &key.selector).into();
    assert_eq!(selectors.len(), 3);
    for (last, now) in [(&whole, &a), (&a, &b), (&b, &whole)] {
        keep(store, root, Some(last), 0);
        let diff = store.verdict_changes(root, "t", &[now]).unwrap();
        assert_eq!(diff.parts, Vec::<String>::new());
        let kept = store.previous_parts(root, "t");
        assert_eq!(
            kept.as_ref(),
            Some(&whole.parts),
            "no note names the filter"
        );
    }
}

/// Keeps a note of `t` in the checkout at `root`, as written `age` seconds ago.
fn keep(store: &Results, root: &Path, key: Option<&VerdictKey>, age: u64) {
    let note = serde_json::json!({ "state": "fresh", "why": "a run" });
    let note = serde_json::from_value(note).unwrap();
    store
        .keep_verdict_note(root, "t", key.cloned(), note)
        .unwrap();
    let file = std::fs::File::options()
        .write(true)
        .open(store.note_path(root, "t"))
        .unwrap();
    file.set_modified(SystemTime::now() - Duration::from_secs(age))
        .unwrap();
}

#[test]
fn the_most_recent_other_checkout_with_a_key_is_compared() {
    let store = &Fixture::new().store;
    let [old] = keys(store, "old", ["run"]);
    let [recent] = keys(store, "recent", ["run"]);
    let roots = ["/a", "/b", "/c", "/none"].map(Path::new);
    keep(store, roots[0], Some(&old), 60);
    keep(store, roots[1], Some(&recent), 30);
    // The newest one says why nothing was looked for, so it has nothing to compare.
    keep(store, roots[2], None, 0);
    let elsewhere = |key| store.verdict_changes_elsewhere(roots.into_iter(), "t", &[key]);
    let (place, diff) = elsewhere(&recent).expect("a note elsewhere");
    assert_eq!((place, diff.parts), (1, Vec::new()));
    let (place, diff) = elsewhere(&old).expect("a note elsewhere");
    assert_eq!((place, diff.parts), (1, vec!["environment".to_owned()]));
    assert_eq!(
        diff.environment,
        ChangedEnvironment::Names(vec!["VAR".into()])
    );
    let nowhere = [Path::new("/none")].into_iter();
    assert!(
        store
            .verdict_changes_elsewhere(nowhere, "t", &[&old])
            .is_none()
    );
    assert!(store.verdict_changes(roots[3], "t", &[&old]).is_none());
}

/// A pass of a target that its group built is kept under another key than one it built alone, and
/// a run looks for both.
#[test]
fn another_build_of_the_same_target_is_no_change() {
    let store = &Fixture::new().store;
    let root = Path::new("/a");
    let [_, grouped] = keys(store, "same", ["alone", "group"]);
    keep(store, root, Some(&grouped), 0);
    let changes = |value| {
        let [alone, grouped] = keys(store, value, ["alone", "group"]);
        let only_alone = store.verdict_changes(root, "t", &[&alone]).unwrap();
        let both = store
            .verdict_changes(root, "t", &[&alone, &grouped])
            .unwrap();
        (only_alone.parts, both.parts)
    };
    let action = "action".to_owned();
    let environment = "environment".to_owned();
    assert_eq!(changes("same"), (vec![action.clone()], Vec::new()));
    assert_eq!(
        changes("other"),
        (vec![action, environment.clone()], vec![environment])
    );
}

#[test]
fn an_older_note_has_no_individual_file_or_program() {
    let old = serde_json::json!({"state":"fresh","why":"changed: files","changed":["files"]});
    let note = serde_json::from_value::<super::VerdictNote>(old.clone()).unwrap();
    assert!(note.details.describe().is_none());
    assert_eq!(serde_json::to_value(&note).unwrap(), old);
}
