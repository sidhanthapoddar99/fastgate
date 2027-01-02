//! Real Cargo builds the Rust tests of one workspace in one call even when the groups set their own
//! features and programs, each check still sees its own features and runs only its own tests,
//! and a pass is reused only by a build made the same way.

use super::rust_group::{SLOW_BUILD, calls, packages, recording, run};
use super::rust_pool::boundary;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, assert_reused, document, target, write};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// `alpha` tests its library with its own feature `probe`; `beta` its library and integration
/// test, with no features; `gamma` its library, binary and integration test with its feature
/// `fast`.
const GROUPS: &str = "\
alpha: { packages: [alpha], features: [probe], programs: [lib] }
beta: { packages: [beta], programs: [lib, tests] }
gamma: { packages: [gamma], features: [fast], programs: [lib, bins, tests] }
";
const ALL: [&str; 4] = ["rust.alpha", "rust.beta", "rust.gamma", "--no-cache"];

/// `alpha` expects its own `probe` on and `dep`'s `extra` on exactly when `expect-extra` exists.
const ALPHA: &str = r#"#[test]
fn features() {
    assert!(cfg!(feature = "probe"), "alpha's own feature is off");
    let expected = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("expect-extra").exists();
    assert_eq!(dep::extra(), expected, "dep's extra");
}
"#;

/// Writes the boundary `rust` with these groups of tests.
fn groups(sample: &Sample, groups: &str) {
    sample.config(&[("boundaries/rust.yaml", &boundary(groups))]);
}

/// A committed workspace of three tested crates with a check each. `beta` turns on `dep`'s `extra`,
/// so `alpha` sees it only when the three build together; `gamma`'s `fast` turns on `dep`'s `more`.
fn workspace() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    groups(&sample, GROUPS);
    let crates = [
        (
            "dep",
            "[features]\nextra = []\nmore = []\n",
            "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n\
             pub fn more() -> bool { cfg!(feature = \"more\") }\n",
        ),
        (
            "alpha",
            "[features]\nprobe = []\n[dependencies]\ndep = { path = '../dep' }\n",
            ALPHA,
        ),
        (
            "beta",
            "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n",
            "pub fn on() -> bool { dep::extra() }\n#[test]\nfn beta() { assert!(on()); }\n",
        ),
        (
            "gamma",
            "[features]\nfast = ['dep/more']\n[dependencies]\ndep = { path = '../dep' }\n",
            "pub fn more() -> bool { dep::more() }\n\
             #[test]\nfn fast() { assert!(cfg!(feature = \"fast\") && more()); }\n",
        ),
    ];
    write_workspace(root, &crates);
    for name in ["beta", "gamma"] {
        let check = if name == "beta" { "on" } else { "more" };
        let test = format!("#[test]\nfn it() {{ assert!({name}::{check}()); }}\n");
        write(root, &format!("{name}/tests/it.rs"), &test);
    }
    fs::write(
        root.join("gamma/src/main.rs"),
        "fn main() {}\n#[test]\nfn bin() { assert!(cfg!(feature = \"fast\")); }\n",
    )
    .expect("binary");
    lock_and_commit(root);
    sample
}

fn lock_and_commit(root: &Path) {
    generate_lockfile(root);
    write(root, ".gitignore", "/target\n");
    commit(root);
}

fn commit(root: &Path) {
    crate::common::commit(root, "workspace");
}

fn expect_extra(sample: &Sample) {
    fs::write(sample.dir.path().join("alpha/expect-extra"), "").expect("marker");
}

fn passed(doc: &Value, name: &str, cases: u64) {
    let row = target(doc, name);
    assert_eq!(row["status"], "passed", "{name}: {doc}");
    assert_eq!(row["cases"]["passed"], cases, "{name}: {doc}");
}

#[test]
fn checks_with_their_own_features_and_programs_build_in_one_cargo_call() {
    let sample = workspace();
    expect_extra(&sample);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &ALL, &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
    assert!(
        calls[0].ends_with("--features alpha/probe,gamma/fast --lib --bins --tests"),
        "{calls:?}"
    );
    passed(&doc, "rust.alpha", 1);
    passed(&doc, "rust.beta", 2);
    passed(&doc, "rust.gamma", 3);
    for name in &ALL[..3] {
        assert_eq!(target(&doc, name)["rust_build"], "group", "{doc}");
    }
    // The one check that ran Cargo counts the build; the run's build time includes it.
    let built: Vec<u64> = ALL[..3]
        .iter()
        .filter_map(|name| target(&doc, name)["phases"]["build_ms"].as_u64())
        .filter(|ms| *ms > 0)
        .collect();
    assert_eq!(built.len(), 1, "one builder: {doc}");
    let run_build = doc["phases"]["build_ms"]
        .as_u64()
        .expect("the run's build time");
    assert!(run_build >= built[0], "{doc}");
}

#[test]
fn programs_that_would_give_a_member_a_test_it_does_not_run_stay_apart() {
    let sample = workspace();
    let root = sample.dir.path();
    // An integration test alpha does not run.
    write(
        root,
        "alpha/tests/never.rs",
        "#[test]\nfn never() { panic!(\"alpha names only its library\"); }\n",
    );
    commit(root);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &ALL, &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    let alpha: Vec<&String> = calls
        .iter()
        .filter(|call| packages(call).contains(&"alpha"))
        .collect();
    assert_eq!(alpha.len(), 1, "{calls:?}");
    assert_eq!(packages(alpha[0]), ["alpha"], "{calls:?}");
    assert!(
        alpha[0].ends_with("--features alpha/probe --lib"),
        "alpha's own programs alone: {calls:?}"
    );
    passed(&doc, "rust.alpha", 1);
    passed(&doc, "rust.beta", 2);
    passed(&doc, "rust.gamma", 3);
}

/// `gamma` is not selected and does not compile. `beta` turns on `dep`'s `extra` in the group, so
/// `alpha` tells whether it was built alone, as the report says.
#[test]
fn a_broken_member_leaves_the_others_green_through_their_own_builds() {
    let sample = workspace();
    let root = sample.dir.path();
    fs::write(root.join("gamma/src/lib.rs"), "invalid Rust code").expect("break");
    fs::write(root.join("alpha/build.rs"), SLOW_BUILD).expect("hold alpha back");
    fs::write(
        root.join("alpha/src/lib.rs"),
        "#[test]\nfn alpha() { assert!(cfg!(feature = \"probe\") && !dep::extra()); }\n",
    )
    .expect("alpha needs only its own feature");
    commit(root);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["rust.alpha", "rust.beta", "--no-cache"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
    assert!(
        calls[0].contains("--features alpha/probe,gamma/fast"),
        "{calls:?}"
    );
    let one = |call: &String| packages(call).len() == 1;
    assert!(calls[1..].iter().all(one), "then one alone: {calls:?}");
    let alone: Vec<&String> = calls[1..]
        .iter()
        .filter(|call| packages(call) == ["alpha"])
        .collect();
    assert_eq!(alone.len(), 1, "alpha built alone: {calls:?}");
    assert!(alone[0].contains("--features probe"), "{calls:?}");
    passed(&doc, "rust.alpha", 1);
    assert_eq!(target(&doc, "rust.alpha")["rust_build"], "alone", "{doc}");
    passed(&doc, "rust.beta", 2);
    // The group's build may have reached `beta` before it stopped.
    let built_alone = calls[1..].iter().any(|call| packages(call) == ["beta"]);
    let expected = if built_alone { "alone" } else { "group" };
    assert_eq!(
        target(&doc, "rust.beta")["rust_build"],
        expected,
        "{calls:?}\n{doc}"
    );
}

/// `alpha-plain` tests `alpha` with no features. One call would build `alpha` once, with
/// `alpha`'s `probe` on, and `alpha-plain` would pass on a feature it never asked for; so `alpha`
/// builds alone and `alpha-plain` fails as its own build does.
#[test]
fn a_check_without_features_never_runs_on_anothers_features_of_its_package() {
    let sample = workspace();
    let root = sample.dir.path();
    let plain = "alpha-plain: { packages: [alpha], programs: [lib] }";
    groups(&sample, &format!("{GROUPS}{plain}"));
    commit(root);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let words = [&["rust.alpha-plain"], &ALL[..]].concat();
    let (doc, exit) = run(&sample, &words, &path);
    assert_eq!(exit, 1, "{doc}");
    let calls = calls(tools.path());
    assert!(
        calls.iter().all(|call| !call.contains("alpha/probe")),
        "{calls:?}"
    );
    let group: Vec<&String> = calls
        .iter()
        .filter(|call| packages(call) == ["alpha", "beta", "gamma"])
        .collect();
    assert_eq!(group.len(), 1, "{calls:?}");
    assert!(group[0].contains("--features gamma/fast"), "{calls:?}");
    passed(&doc, "rust.alpha", 1);
    assert_eq!(target(&doc, "rust.alpha")["rust_build"], "alone", "{doc}");
    assert_eq!(
        target(&doc, "rust.alpha-plain")["status"],
        "failed",
        "{doc}"
    );
    assert_eq!(
        target(&doc, "rust.alpha-plain")["rust_build"],
        "group",
        "{doc}"
    );
    passed(&doc, "rust.beta", 2);
    passed(&doc, "rust.gamma", 3);
}

/// `b`'s feature `bx` turns on `a`'s `y`, which does not compile. The group's call carries `bx`
/// even when only `a` and `c` are selected, so `a` must not fail for it: it builds alone and
/// passes.
#[test]
fn a_package_that_breaks_only_with_another_checks_feature_builds_alone() {
    let sample = Sample::new();
    let root = sample.dir.path();
    groups(
        &sample,
        "a: { packages: [a], programs: [lib] }\n\
         b: { packages: [b], features: [bx], programs: [lib] }\n\
         c: { packages: [c], programs: [lib] }",
    );
    write_workspace(
        root,
        &[
            (
                "a",
                "[features]\ny = []\n",
                "#[cfg(feature = \"y\")]\ncompile_error!(\"y breaks a\");\n\
                 pub fn a() {}\n#[test]\nfn a_test() { a(); }\n",
            ),
            (
                "b",
                "[features]\nbx = ['a/y']\n[dependencies]\na = { path = '../a' }\n",
                "#[test]\nfn b() { a::a(); }\n",
            ),
            ("c", "", "#[test]\nfn c() {}\n"),
        ],
    );
    lock_and_commit(root);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["rust.a", "rust.c", "--no-cache"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(packages(&calls[0]), ["a", "b", "c"], "{calls:?}");
    assert!(calls[0].contains("--features b/bx"), "{calls:?}");
    let alone: Vec<&String> = calls[1..]
        .iter()
        .filter(|call| packages(call) == ["a"])
        .collect();
    assert_eq!(alone.len(), 1, "a built alone: {calls:?}");
    passed(&doc, "rust.a", 1);
    assert_eq!(target(&doc, "rust.a")["rust_build"], "alone", "{doc}");
    passed(&doc, "rust.c", 1);
}

/// Runs `fastgate run` with `checks` in `sample`, so a reused pass sees the same environment in
/// every run.
fn run_shared(sample: &Sample, checks: &[&str]) -> Value {
    let out = sample
        .kept_command()
        .args(["run", "--only", "tests"])
        .args(checks)
        .args(["--json", "--no-fail-fast"])
        .output()
        .expect("run");
    let (doc, exit) = document(&out);
    assert!(exit <= 1, "{doc}");
    doc
}

/// Runs `checks` once, which builds them and stores the passes a later run can match, then waits
/// so the next run's look at the inputs comes well after this run's.
fn warm(sample: &Sample, checks: &[&str]) -> Value {
    let doc = run_shared(sample, checks);
    std::thread::sleep(std::time::Duration::from_secs(2));
    doc
}

/// `solo` tests `dep` in its own output folder, so it never builds with the other checks. Every
/// run below selects it, so every run has the same shape and the same environment, and only the
/// build `alpha` gets can tell its passes apart.
const SOLO: &str = "solo: { packages: [dep], target-dir: target-solo }";

/// The workspace with `solo` beside its other checks.
fn cached() -> Sample {
    let sample = workspace();
    let root = sample.dir.path();
    groups(&sample, &format!("{GROUPS}{SOLO}"));
    let dep = fs::read_to_string(root.join("dep/src/lib.rs")).expect("dep");
    fs::write(
        root.join("dep/src/lib.rs"),
        format!("{dep}#[test]\nfn dep() {{}}\n"),
    )
    .expect("dep test");
    fs::write(root.join(".gitignore"), "/target\n/target-solo\n").expect("ignore");
    commit(root);
    sample
}

/// `alpha` alone has `dep`'s `extra` off, and the call for all three turns it on, so the pass of the
/// first build says nothing of the second one.
#[test]
fn a_pass_is_never_reused_by_a_build_made_another_way() {
    let sample = cached();
    let alone = ["rust.alpha", "rust.solo"];
    let first = warm(&sample, &alone);
    passed(&first, "rust.alpha", 1);
    assert_eq!(
        target(&first, "rust.alpha")["rust_build"],
        "alone",
        "{first}"
    );
    assert_reused(&run_shared(&sample, &alone), &["rust.alpha"]);
    let next = run_shared(&sample, &["rust.alpha", "rust.beta", "rust.solo"]);
    // `solo` reuses its pass, so the environment is the same and only `alpha`'s build differs.
    assert_reused(&next, &["rust.solo"]);
    let alpha = target(&next, "rust.alpha");
    assert_eq!(alpha["cache"]["state"], "fresh", "{next}");
    assert_eq!(alpha["status"], "failed", "{next}");
    assert_eq!(alpha["rust_build"], "group", "{next}");
}
