//! A run of a part of a build that its build folder already holds asks Cargo for all of it, so
//! Cargo compiles only what changed and each crate keeps its one set of features.

use super::rust_group::{SLOW_BUILD, calls, packages, recording, run};
use crate::common::cargo::{generate_lockfile, write_crate, write_workspace};
use crate::common::{Sample, assert_reused, build_notes, commit, document, git, target, write};
use serde_json::Value;
use std::fs;
use std::path::Path;

const ALL: &str = "[boundary.lane-all]\npaths = ['**/*.rs', 'Cargo.toml']\n[target.all]\nrunner = 'rust'\nboundary = 'lane-all'\n";
const APART: &str = "
[target.alpha]
runner = 'rust'
packages = ['alpha']
[target.beta]
runner = 'rust'
packages = ['beta']
";

/// `beta` turns on `dep`'s `extra` feature, so `alpha` sees it only in a build with `beta`, and
/// `alpha`'s case says which of the two judged it.
fn workspace(config: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(root, "fastgate.toml", &crate::common::bounded(config));
    write(root, ".gitignore", "/target\n");
    let extra = "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n";
    let on_dep = "[dependencies]\ndep = { path = '../dep' }\n";
    let with_extra = "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n";
    write_workspace(
        root,
        &[
            ("dep", "[features]\nextra = []\n", extra),
            ("alpha", on_dep, ""),
            (
                "beta",
                with_extra,
                "#[test]\nfn beta() { assert!(dep::extra()); }\n",
            ),
        ],
    );
    write(root, "alpha/src/lib.rs", &alpha(true, ""));
    generate_lockfile(root);
    commit(root, "a workspace");
    sample
}

/// `alpha`, whose case passes when `dep` has the feature or not, as `extra` says.
fn alpha(extra: bool, more: &str) -> String {
    format!("#[test]\nfn alpha() {{ assert_eq!(dep::extra(), {extra}); }}\n{more}")
}

/// What one run said, the `cargo test --no-run` calls it made and the crates that it compiled, for
/// its doctests too.
struct Ran {
    doc: Value,
    exit: i32,
    calls: Vec<String>,
    compiled: Vec<String>,
}

fn go(sample: &Sample, words: &[&str], name: &str) -> Ran {
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let words: Vec<&str> = words.iter().copied().chain(["--no-cache"]).collect();
    let (doc, exit) = run(sample, &words, &path);
    let log = target(&doc, name)["log"]
        .as_str()
        .expect("the target's log")
        .to_owned();
    let log = fs::read_to_string(log).expect("the log");
    let compiled = |line: &str| {
        Some(
            line.trim()
                .strip_prefix("Compiling ")?
                .split(' ')
                .next()?
                .to_owned(),
        )
    };
    Ran {
        exit,
        calls: calls(tools.path()),
        compiled: log.lines().filter_map(compiled).collect(),
        doc,
    }
}

impl Ran {
    fn built(&self, name: &str) -> &str {
        target(&self.doc, name)["rust_build"]
            .as_str()
            .unwrap_or("none")
    }

    fn cases(&self) -> u64 {
        self.doc["cases"]["passed"].as_u64().expect("a count")
    }
}

fn edit(root: &Path, extra: bool, note: &str) {
    write(
        root,
        "alpha/src/lib.rs",
        &alpha(extra, &format!("// {note}\n")),
    );
}

#[test]
fn a_narrowed_run_takes_its_tests_from_the_whole_build_its_folder_holds() {
    let sample = workspace(ALL);
    let root = sample.dir.path();
    let full = go(&sample, &["all"], "all");
    assert_eq!((full.exit, full.cases()), (0, 2), "{}", full.doc);

    edit(root, true, "an edit");
    let narrowed = go(&sample, &["--changed", "HEAD"], "all");
    assert_eq!(narrowed.exit, 0, "{}", narrowed.doc);
    assert_eq!(narrowed.calls.len(), 1, "{:?}", narrowed.calls);
    assert!(
        packages(&narrowed.calls[0]).is_empty(),
        "{:?}",
        narrowed.calls
    );
    assert_eq!(narrowed.built("all"), "whole", "{}", narrowed.doc);
    assert_eq!(narrowed.compiled, ["alpha"], "no second set of features");
    assert_eq!(narrowed.cases(), 1, "only alpha's case: {}", narrowed.doc);

    // A compile error in the edited package is the target's own, and the folder keeps the build.
    write(root, "alpha/src/lib.rs", "fn broken() -> u8 { \"no\" }\n");
    let broken = go(&sample, &["--changed", "HEAD"], "all");
    assert_eq!((broken.exit, broken.calls.len()), (1, 1), "{}", broken.doc);
    edit(root, true, "repaired");
    assert_eq!(
        go(&sample, &["--changed", "HEAD"], "all").built("all"),
        "whole"
    );
}

#[test]
fn a_narrowed_run_builds_alone_where_no_whole_build_is_held() {
    let sample = workspace(ALL);
    edit(sample.dir.path(), false, "the first run of this folder");
    for _ in 0..2 {
        let narrowed = go(&sample, &["--changed", "HEAD"], "all");
        assert_eq!(narrowed.exit, 0, "{}", narrowed.doc);
        assert_eq!(narrowed.calls.len(), 1, "{:?}", narrowed.calls);
        assert_eq!(
            packages(&narrowed.calls[0]),
            ["alpha"],
            "{:?}",
            narrowed.calls
        );
        assert_eq!(narrowed.built("all"), "alone", "{}", narrowed.doc);
    }
}

#[test]
fn a_build_of_another_profile_or_an_unusable_record_counts_as_nothing_held() {
    let sample = workspace(ALL);
    let root = sample.dir.path();
    assert_eq!(go(&sample, &["all"], "all").exit, 0);
    let narrowed = |extra: bool, note: &str| {
        edit(root, extra, note);
        let ran = go(&sample, &["--changed", "HEAD"], "all");
        assert_eq!(ran.exit, 0, "{note}: {}", ran.doc);
        ran.built("all").to_owned()
    };
    let other = format!("[rust.test.profile]\nopt-level = 1\n{ALL}");
    write(root, "fastgate.toml", &crate::common::bounded(other));
    commit(root, "another profile");
    assert_eq!(narrowed(false, "another profile"), "alone");
    write(root, "fastgate.toml", &crate::common::bounded(ALL));
    write(root, "alpha/src/lib.rs", &alpha(true, ""));
    commit(root, "the first profile again");
    assert_eq!(narrowed(true, "the first profile"), "whole");

    let records = build_notes::notes(sample.home.path(), "held");
    assert_eq!(records.len(), 1, "one build folder: {records:?}");
    let records = &records[0];
    for record in fs::read_dir(records).expect("the records") {
        let record = record.expect("a record").path();
        let token = build_notes::token(&record);
        let text = format!("{token}\n/another/checkout");
        fs::write(record, text).expect("its builder");
    }
    assert_eq!(narrowed(false, "another checkout built last"), "alone");
    fs::remove_dir_all(records).expect("the records");
    fs::write(records, "not a folder").expect("a file in their place");
    assert_eq!(narrowed(false, "no records"), "alone");
    edit(root, true, "a full run writes none");
    assert_eq!(go(&sample, &["all"], "all").exit, 0);
}

#[test]
fn a_named_test_that_the_whole_build_leaves_out_is_built_alone() {
    let sample = workspace(ALL);
    let root = sample.dir.path();
    let off = "[dependencies]\ndep = { path = '../dep' }\n[[test]]\nname = 'apart'\ntest = false\n";
    write_crate(root, "alpha", off, &alpha(true, ""));
    write(root, "alpha/tests/apart.rs", "#[test]\nfn apart() {}\n");
    commit(root, "a test its manifest switches off");
    assert_eq!(go(&sample, &["all"], "all").exit, 0);
    write(
        root,
        "alpha/tests/apart.rs",
        "#[test]\nfn apart() {}\n// edited\n",
    );
    let named = go(&sample, &["--changed", "HEAD"], "all");
    assert_eq!((named.exit, named.cases()), (0, 1), "{}", named.doc);
    assert_eq!(named.built("all"), "alone", "{}", named.doc);
}

#[test]
fn one_target_takes_its_groups_build_only_where_the_folder_holds_it() {
    let sample = workspace(APART);
    let root = sample.dir.path();
    edit(root, false, "nothing held");
    let cold = go(&sample, &["alpha"], "alpha");
    assert_eq!(
        (cold.exit, cold.built("alpha")),
        (0, "alone"),
        "{}",
        cold.doc
    );
    assert_eq!(packages(&cold.calls[0]), ["alpha"], "{:?}", cold.calls);

    edit(root, true, "the group runs");
    assert_eq!(go(&sample, &["alpha", "beta"], "alpha").exit, 0);
    edit(root, true, "the group's build is held");
    let warm = go(&sample, &["alpha"], "alpha");
    assert_eq!(
        (warm.exit, warm.built("alpha")),
        (0, "group"),
        "{}",
        warm.doc
    );
    assert_eq!(
        packages(&warm.calls[0]),
        ["alpha", "beta"],
        "{:?}",
        warm.calls
    );
    assert_eq!(warm.compiled, ["alpha"]);
    assert_eq!(warm.cases(), 1, "{}", warm.doc);
}

#[test]
fn a_pass_of_the_group_answers_one_target_only_in_the_checkout_that_made_it() {
    let sample = workspace(APART);
    let root = sample.dir.path();
    let ends = |folder: &Path, targets: &[&str], ended: i32| {
        let mut run = sample.kept_command();
        // A shell names the folder it runs in.
        run.current_dir(folder).env("PWD", folder);
        let out = run.arg("run").args(targets).arg("--json").output();
        let (doc, exit) = document(&out.expect("run"));
        assert_eq!(exit, ended, "{doc}");
        doc
    };
    let passes = |targets: &[&str]| ends(root, targets, 0);
    // A source written too recently has a time that cannot be trusted yet.
    let settle = || std::thread::sleep(std::time::Duration::from_secs(3));
    edit(root, false, "nothing held");
    settle();
    let doc = passes(&["alpha"]);
    assert_eq!(target(&doc, "alpha")["rust_build"], "alone", "{doc}");
    assert_reused(&passes(&["alpha"]), &["alpha"]);
    edit(root, true, "the group runs");
    settle();
    passes(&["alpha", "beta"]);
    assert_reused(&passes(&["alpha"]), &["alpha"]);
    assert_reused(&passes(&["alpha", "beta"]), &["alpha", "beta"]);

    // Another checkout has no build of the group, and `alpha` alone lacks the feature.
    commit(root, "the group's feature");
    let other = tempfile::tempdir().expect("a folder");
    let other = other.path().join("other");
    let add = ["worktree", "add", "-q", other.to_str().expect("a path")];
    git(root, &add);
    let doc = ends(&other, &["alpha"], 1);
    assert_eq!(target(&doc, "alpha")["rust_build"], "alone", "{doc}");
}

/// Every run of `alpha` by itself used to find the pass that it made before its group failed.
#[test]
fn a_failure_in_the_groups_build_takes_the_pass_that_one_target_made_alone() {
    let sample = workspace(APART);
    let root = sample.dir.path();
    let ends = |targets: &[&str], ended: i32| {
        let mut run = sample.kept_command();
        let out = run.arg("run").args(targets).arg("--json").output();
        let (doc, exit) = document(&out.expect("run"));
        assert_eq!(exit, ended, "{doc}");
        doc
    };
    edit(root, false, "only alone");
    std::thread::sleep(std::time::Duration::from_secs(3));
    ends(&["alpha"], 0);
    assert_reused(&ends(&["alpha"], 0), &["alpha"]);
    ends(&["alpha", "beta"], 1);
    let doc = ends(&["alpha"], 1);
    assert_eq!(target(&doc, "alpha")["rust_build"], "group", "{doc}");
}

#[test]
fn a_broken_package_the_edit_did_not_reach_leaves_the_edited_one_its_own_build() {
    let sample = workspace(ALL);
    let root = sample.dir.path();
    write(root, "alpha/build.rs", SLOW_BUILD);
    commit(root, "a slow build script");
    assert_eq!(go(&sample, &["all"], "all").exit, 0);
    write(root, "beta/src/lib.rs", "invalid Rust code");
    commit(root, "beta is broken");
    edit(root, false, "its own features");
    let first = go(&sample, &["--changed", "HEAD"], "all");
    assert_eq!(
        (first.exit, first.built("all")),
        (0, "alone"),
        "{}",
        first.doc
    );
    assert_eq!(
        first.calls.len(),
        2,
        "the whole build, then its own: {:?}",
        first.calls
    );
    // The whole build no longer stands, so the next run does not wait for it to fail again.
    edit(root, false, "a second edit");
    let second = go(&sample, &["--changed", "HEAD"], "all");
    assert_eq!(
        (second.exit, second.calls.len()),
        (0, 1),
        "{:?}",
        second.calls
    );
}
