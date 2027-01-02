//! A run of a part of a build that its build folder already holds asks Cargo for all of it, so
//! Cargo compiles only what changed and each crate keeps its one set of features.

use super::rust_group::{SLOW_BUILD, calls, packages, recording, run};
use super::rust_pool::boundary;
use crate::common::cargo::{generate_lockfile, write_crate, write_workspace};
use crate::common::{Sample, assert_reused, build_notes, commit, document, git, target, write};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// One group with every package of the workspace.
fn all() -> String {
    boundary("all: {}").replace("['**']", "['**/*.rs', '**/Cargo.toml']")
}

fn apart() -> String {
    boundary("alpha: { packages: [alpha] }\nbeta: { packages: [beta] }")
}

/// `beta` turns on `dep`'s `extra` feature, so `alpha` sees it only in a build with `beta`, and
/// `alpha`'s case says which of the two judged it.
fn workspace(rust: &str) -> Sample {
    let sample = Sample::with_config(&[("boundaries/rust.yaml", rust)]);
    let root = sample.dir.path();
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
        .expect("the check's log")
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
    let sample = workspace(&all());
    let root = sample.dir.path();
    // The first runs of this folder find no whole build, and make none.
    edit(root, false, "nothing held");
    for _ in 0..2 {
        let narrowed = go(&sample, &["--changed", "HEAD"], "rust.all");
        assert_eq!(narrowed.exit, 0, "{}", narrowed.doc);
        assert_eq!(narrowed.calls.len(), 1, "{:?}", narrowed.calls);
        let built = packages(&narrowed.calls[0]);
        assert_eq!(built, ["alpha"], "{:?}", narrowed.calls);
        assert_eq!(narrowed.built("rust.all"), "alone", "{}", narrowed.doc);
    }

    edit(root, true, "the whole build");
    let full = go(&sample, &["rust.all"], "rust.all");
    assert_eq!((full.exit, full.cases()), (0, 2), "{}", full.doc);

    edit(root, true, "an edit");
    let narrowed = go(&sample, &["--changed", "HEAD"], "rust.all");
    assert_eq!(narrowed.exit, 0, "{}", narrowed.doc);
    assert_eq!(narrowed.calls.len(), 1, "{:?}", narrowed.calls);
    let mut whole = packages(&narrowed.calls[0]);
    whole.sort_unstable();
    assert_eq!(whole, ["alpha", "beta", "dep"], "{:?}", narrowed.calls);
    assert_eq!(narrowed.built("rust.all"), "whole", "{}", narrowed.doc);
    assert_eq!(narrowed.compiled, ["alpha"], "no second set of features");
    assert_eq!(narrowed.cases(), 1, "only alpha's case: {}", narrowed.doc);

    // A compile error in the edited package is the check's own, and the folder keeps the build.
    write(root, "alpha/src/lib.rs", "fn broken() -> u8 { \"no\" }\n");
    let broken = go(&sample, &["--changed", "HEAD"], "rust.all");
    assert_eq!((broken.exit, broken.calls.len()), (1, 1), "{}", broken.doc);
    edit(root, true, "repaired");
    assert_eq!(
        go(&sample, &["--changed", "HEAD"], "rust.all").built("rust.all"),
        "whole"
    );
}

#[test]
fn a_build_of_another_profile_or_an_unusable_record_counts_as_nothing_held() {
    let sample = workspace(&all());
    let root = sample.dir.path();
    assert_eq!(go(&sample, &["rust.all"], "rust.all").exit, 0);
    let narrowed = |extra: bool, note: &str| {
        edit(root, extra, note);
        let ran = go(&sample, &["--changed", "HEAD"], "rust.all");
        assert_eq!(ran.exit, 0, "{note}: {}", ran.doc);
        ran.built("rust.all").to_owned()
    };
    let rust = all();
    let rust = ("boundaries/rust.yaml", &*rust);
    sample.config(&[rust, ("languages/rust.yaml", "profile: { opt-level: 1 }\n")]);
    commit(root, "another profile");
    assert_eq!(narrowed(false, "another profile"), "alone");
    sample.config(&[rust]);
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
    assert_eq!(go(&sample, &["rust.all"], "rust.all").exit, 0);
}

#[test]
fn a_named_test_that_the_whole_build_leaves_out_is_built_alone() {
    let sample = workspace(&all());
    let root = sample.dir.path();
    let off = "[dependencies]\ndep = { path = '../dep' }\n[[test]]\nname = 'apart'\ntest = false\n";
    write_crate(root, "alpha", off, &alpha(true, ""));
    write(root, "alpha/tests/apart.rs", "#[test]\nfn apart() {}\n");
    commit(root, "a test its manifest switches off");
    assert_eq!(go(&sample, &["rust.all"], "rust.all").exit, 0);
    write(
        root,
        "alpha/tests/apart.rs",
        "#[test]\nfn apart() {}\n// edited\n",
    );
    let named = go(&sample, &["--changed", "HEAD"], "rust.all");
    assert_eq!((named.exit, named.cases()), (0, 1), "{}", named.doc);
    assert_eq!(named.built("rust.all"), "alone", "{}", named.doc);
}

#[test]
fn one_check_takes_the_build_of_several_only_where_the_folder_holds_it() {
    let sample = workspace(&apart());
    let root = sample.dir.path();
    edit(root, false, "nothing held");
    let cold = go(&sample, &["rust.alpha"], "rust.alpha");
    assert_eq!(
        (cold.exit, cold.built("rust.alpha")),
        (0, "alone"),
        "{}",
        cold.doc
    );
    assert_eq!(packages(&cold.calls[0]), ["alpha"], "{:?}", cold.calls);

    edit(root, true, "the group runs");
    assert_eq!(
        go(&sample, &["rust.alpha", "rust.beta"], "rust.alpha").exit,
        0
    );
    edit(root, true, "the group's build is held");
    let warm = go(&sample, &["rust.alpha"], "rust.alpha");
    assert_eq!(
        (warm.exit, warm.built("rust.alpha")),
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
fn a_pass_of_a_shared_build_answers_one_check_only_in_the_checkout_that_made_it() {
    apart_and_as_a_group(&workspace(&apart()));
}

fn apart_and_as_a_group(sample: &Sample) {
    let root = sample.dir.path();
    let (one, both) = (&["rust.alpha"][..], &["rust.alpha", "rust.beta"][..]);
    let ends = |folder: &Path, checks: &[&str], ended: i32| {
        let mut run = sample.kept_command();
        // A shell names the folder it runs in.
        run.current_dir(folder).env("PWD", folder);
        let out = run.arg("run").args(checks).arg("--json").output();
        let (doc, exit) = document(&out.expect("run"));
        assert_eq!(exit, ended, "{doc}");
        doc
    };
    let passes = |checks: &[&str]| ends(root, checks, 0);
    let why = || {
        let out = sample
            .kept_command()
            .args(["why", "rust.alpha"])
            .output()
            .expect("why");
        assert!(out.status.success());
        crate::common::stdout(&out)
    };
    let shared = "The last pass used a build with packages from rust.beta.";
    // A source written too recently has a time that cannot be trusted yet.
    let settle = || std::thread::sleep(std::time::Duration::from_millis(2_200));
    edit(root, false, "nothing held");
    settle();
    let doc = passes(one);
    assert_eq!(target(&doc, "rust.alpha")["rust_build"], "alone", "{doc}");
    assert_reused(&passes(one), one);
    assert!(!why().contains(shared));
    // A failure in the group's build takes back the pass that `alpha` made alone.
    ends(root, both, 1);
    let doc = ends(root, one, 1);
    assert_eq!(target(&doc, "rust.alpha")["rust_build"], "group", "{doc}");
    edit(root, true, "the group runs");
    settle();
    passes(both);
    assert!(why().contains(shared), "{}", why());
    assert_reused(&passes(one), one);
    assert!(why().contains(shared), "{}", why());
    assert_reused(&passes(both), both);

    // Another checkout has no build of the group, and `alpha` alone lacks the feature.
    commit(root, "the group's feature");
    let other = tempfile::tempdir().expect("a folder");
    let other = other.path().join("other");
    let add = ["worktree", "add", "-q", other.to_str().expect("a path")];
    git(root, &add);
    let doc = ends(&other, one, 1);
    assert_eq!(target(&doc, "rust.alpha")["rust_build"], "alone", "{doc}");
}

#[test]
fn a_broken_package_the_edit_did_not_reach_leaves_the_edited_one_its_own_build() {
    let sample = workspace(&all());
    let root = sample.dir.path();
    write(root, "alpha/build.rs", SLOW_BUILD);
    commit(root, "a slow build script");
    assert_eq!(go(&sample, &["rust.all"], "rust.all").exit, 0);
    write(root, "beta/src/lib.rs", "invalid Rust code");
    commit(root, "beta is broken");
    edit(root, false, "its own features");
    let first = go(&sample, &["--changed", "HEAD"], "rust.all");
    assert_eq!(
        (first.exit, first.built("rust.all")),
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
    let second = go(&sample, &["--changed", "HEAD"], "rust.all");
    assert_eq!(
        (second.exit, second.calls.len()),
        (0, 1),
        "{:?}",
        second.calls
    );
}

#[test]
fn improve_names_the_extra_dependency_feature_and_how_to_test_alone() {
    let sample = workspace(&apart());
    let out = sample
        .kept_command()
        .arg("improve")
        .output()
        .expect("improve");
    let text = crate::common::stdout(&out);
    assert!(out.status.success(), "{text}");
    assert!(
        text.contains("rust.alpha may pass only with the other checks"),
        "{text}"
    );
    assert!(text.contains("cargo test -p alpha"), "{text}");
    assert!(text.contains("alpha/Cargo.toml"), "{text}");
    assert!(text.contains(r#"features = ["extra"]"#), "{text}");
    assert!(!text.contains("cargo test -p beta"), "{text}");
    let (doc, _) = document(
        &sample
            .kept_command()
            .args(["improve", "--json"])
            .output()
            .expect("improve"),
    );
    let changes = doc["changes"].as_array().expect("changes");
    assert_eq!(changes.len(), 1, "{doc}");
    assert!(
        changes[0]["message"]
            .as_str()
            .unwrap()
            .contains("cargo test -p alpha")
    );
}

#[test]
fn improve_skips_a_group_when_cargo_cannot_read_its_locked_tree() {
    let sample = workspace(&apart());
    let lock = sample.dir.path().join("Cargo.lock");
    fs::remove_file(&lock).expect("remove the fixture lock");
    let out = sample
        .kept_command()
        .args(["improve", "--json"])
        .output()
        .expect("improve");
    let (doc, _) = document(&out);
    assert!(out.status.success(), "{doc}");
    assert_eq!(doc["changes"], serde_json::json!([]));
    assert!(!lock.exists());
}

#[test]
fn improve_compares_the_group_once_and_limits_the_one_finding_to_three_checks() {
    let groups = ["a", "b", "c", "d", "enables"];
    let checks = groups.map(|n| format!("{n}: {{ packages: [{n}] }}"));
    let sample = Sample::with_config(&[("boundaries/rust.yaml", &boundary(&checks.join("\n")))]);
    let root = sample.dir.path();
    let mut crates = vec![("dep", "[features]\nextra=[]\n", "")];
    for name in groups {
        let dep = if name == "enables" {
            "[dependencies]\ndep={path='../dep',features=['extra']}\n"
        } else {
            "[dependencies]\ndep={path='../dep'}\n"
        };
        crates.push((name, dep, "#[test] fn works() {}\n"));
    }
    write_workspace(root, &crates);
    generate_lockfile(root);
    commit(root, "four checks could use the feature");
    let tools = tempfile::tempdir().expect("tools");
    let calls = tools.path().join("trees");
    let body = format!(
        r#"if [ "$1" = tree ]; then echo "$*" >> '{}'; fi"#,
        calls.display()
    );
    let path = crate::common::fixture::cargo_shim(tools.path(), &body);
    let out = sample
        .kept_command()
        .args(["improve", "--json"])
        .env("PATH", &path)
        .output()
        .expect("improve");
    let (doc, _) = document(&out);
    assert!(out.status.success(), "{doc}");
    let changes = doc["changes"].as_array().unwrap();
    assert_eq!(changes.len(), 1, "{doc}");
    let message = changes[0]["message"].as_str().unwrap();
    assert_eq!(message.matches("cargo test -p").count(), 3, "{message}");
    let lines = fs::read_to_string(calls).expect("Cargo calls");
    assert_eq!(lines.lines().count(), 4, "{lines}");
    assert!(
        lines
            .lines()
            .all(|s| s.contains("--locked") && s.contains("--offline"))
    );
}
