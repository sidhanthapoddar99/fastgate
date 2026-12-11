//! Real Cargo builds the Rust targets of one workspace in one call even when they set their own
//! features and target kinds, each target still sees its own features and runs only its own tests,
//! and a pass is reused only by a build made the same way.

use super::rust_group::{SLOW_BUILD, calls, packages, recording, run, target};
use crate::common::{Sample, code, fixture, stdout};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// `alpha` tests its library with its own feature `probe`; `beta` its library and integration
/// test, with no features; `gamma` its library, binary and integration test with its feature
/// `fast`.
const TARGETS: &str = "
[target.alpha]
runner = 'rust'
packages = ['alpha']
features = ['probe']
lib = true
[target.beta]
runner = 'rust'
packages = ['beta']
lib = true
tests = true
[target.gamma]
runner = 'rust'
packages = ['gamma']
features = ['fast']
lib = true
bins = true
tests = true
";

/// `alpha` expects its own `probe` on and `dep`'s `extra` on exactly when `expect-extra` exists.
const ALPHA: &str = r#"#[test]
fn features() {
    assert!(cfg!(feature = "probe"), "alpha's own feature is off");
    let expected = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("expect-extra").exists();
    assert_eq!(dep::extra(), expected, "dep's extra");
}
"#;

/// A committed workspace of three tested crates whose targets each add `extra` to their table.
/// `beta` turns on `dep`'s `extra`, so `alpha` sees it only when it builds with its group;
/// `gamma`'s `fast` turns on `dep`'s `more`.
fn workspace(extra: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let targets = TARGETS.replace("runner = 'rust'\n", &format!("runner = 'rust'\n{extra}"));
    fs::write(root.join("fastgate.toml"), targets).expect("config");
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
    write_crates(root, &crates);
    for name in ["beta", "gamma"] {
        fs::create_dir_all(root.join(name).join("tests")).expect("tests folder");
        let check = if name == "beta" { "on" } else { "more" };
        fs::write(
            root.join(name).join("tests/it.rs"),
            format!("#[test]\nfn it() {{ assert!({name}::{check}()); }}\n"),
        )
        .expect("integration test");
    }
    fs::write(
        root.join("gamma/src/main.rs"),
        "fn main() {}\n#[test]\nfn bin() { assert!(cfg!(feature = \"fast\")); }\n",
    )
    .expect("binary");
    lock_and_commit(root);
    sample
}

/// A workspace of `crates`, each its name, its manifest's extra lines and its library's source.
fn write_crates(root: &Path, crates: &[(&str, &str, &str)]) {
    let members: Vec<String> = crates
        .iter()
        .map(|(name, ..)| format!("'{name}'"))
        .collect();
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[workspace]\nresolver = '3'\nmembers = [{}]\n",
            members.join(", ")
        ),
    )
    .expect("workspace");
    for (name, extra, source) in crates {
        let folder = root.join(name);
        fs::create_dir_all(folder.join("src")).expect("crate folder");
        fs::write(
            folder.join("Cargo.toml"),
            format!("[package]\nname = '{name}'\nversion = '0.1.0'\nedition = '2024'\n{extra}"),
        )
        .expect("crate manifest");
        fs::write(folder.join("src/lib.rs"), source).expect("crate source");
    }
}

fn lock_and_commit(root: &Path) {
    let lock = std::process::Command::new("cargo")
        .args(["generate-lockfile", "--offline"])
        .current_dir(root)
        .output()
        .expect("cargo");
    assert!(lock.status.success(), "{lock:?}");
    fs::write(root.join(".gitignore"), "/target\n").expect("ignore");
    commit(root);
}

fn commit(root: &Path) {
    crate::common::git(root, &["add", "-A"]);
    crate::common::git(root, &["commit", "-qm", "workspace"]);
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
fn targets_with_their_own_features_and_kinds_build_in_one_cargo_call() {
    let sample = workspace("");
    expect_extra(&sample);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma", "--no-cache"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
    assert!(
        calls[0].ends_with("--features alpha/probe,gamma/fast --lib --bins --tests"),
        "{calls:?}"
    );
    passed(&doc, "alpha", 1);
    passed(&doc, "beta", 2);
    passed(&doc, "gamma", 3);
    for name in ["alpha", "beta", "gamma"] {
        assert_eq!(target(&doc, name)["rust_build"], "group", "{doc}");
    }
    // The one target that ran Cargo counts the build; the run's build time includes it.
    let built: Vec<u64> = ["alpha", "beta", "gamma"]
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
fn kinds_that_would_give_a_member_a_test_it_does_not_run_stay_apart() {
    let sample = workspace("");
    let root = sample.dir.path();
    fs::create_dir_all(root.join("alpha/tests")).expect("alpha tests");
    fs::write(
        root.join("alpha/tests/never.rs"),
        "#[test]\nfn never() { panic!(\"alpha names only its library\"); }\n",
    )
    .expect("an integration test alpha does not run");
    commit(root);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "gamma", "--no-cache"], &path);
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
        "alpha's own kinds alone: {calls:?}"
    );
    passed(&doc, "alpha", 1);
    passed(&doc, "beta", 2);
    passed(&doc, "gamma", 3);
}

#[test]
fn a_broken_featured_member_leaves_the_others_green_through_their_own_builds() {
    let sample = workspace("");
    let root = sample.dir.path();
    fs::write(root.join("gamma/src/lib.rs"), "invalid Rust code").expect("break");
    fs::write(root.join("alpha/build.rs"), SLOW_BUILD).expect("hold alpha back");
    fs::write(
        root.join("alpha/src/lib.rs"),
        "#[test]\nfn alpha() { assert!(cfg!(feature = \"probe\")); }\n",
    )
    .expect("alpha needs only its own feature");
    commit(root);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let (doc, exit) = run(&sample, &["alpha", "beta", "--no-cache"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(packages(&calls[0]), ["alpha", "beta", "gamma"], "{calls:?}");
    assert!(
        calls[0].contains("--features alpha/probe,gamma/fast"),
        "{calls:?}"
    );
    let alone: Vec<&String> = calls[1..]
        .iter()
        .filter(|call| packages(call) == ["alpha"])
        .collect();
    assert_eq!(alone.len(), 1, "alpha built alone: {calls:?}");
    assert!(alone[0].contains("--features probe"), "{calls:?}");
    passed(&doc, "alpha", 1);
    assert_eq!(target(&doc, "alpha")["rust_build"], "alone", "{doc}");
    passed(&doc, "beta", 2);
}

/// `alpha-plain` tests `alpha` with no features. One call would build `alpha` once, with
/// `alpha`'s `probe` on, and `alpha-plain` would pass on a feature it never asked for; so `alpha`
/// builds alone and `alpha-plain` fails as its own build does.
#[test]
fn a_target_without_features_never_runs_on_another_targets_features_of_its_package() {
    let sample = workspace("");
    let root = sample.dir.path();
    let config = fs::read_to_string(root.join("fastgate.toml")).expect("config");
    fs::write(
        root.join("fastgate.toml"),
        format!(
            "{config}[target.alpha-plain]\nrunner = 'rust'\npackages = ['alpha']\nlib = true\n"
        ),
    )
    .expect("a plain target of alpha");
    commit(root);
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let targets = ["alpha", "alpha-plain", "beta", "gamma", "--no-cache"];
    let (doc, exit) = run(&sample, &targets, &path);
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
    passed(&doc, "alpha", 1);
    assert_eq!(target(&doc, "alpha")["rust_build"], "alone", "{doc}");
    assert_eq!(target(&doc, "alpha-plain")["status"], "failed", "{doc}");
    assert_eq!(target(&doc, "alpha-plain")["rust_build"], "group", "{doc}");
    passed(&doc, "beta", 2);
    passed(&doc, "gamma", 3);
}

/// `b`'s feature `bx` turns on `a`'s `y`, which does not compile. The group's call carries `bx`
/// even when only `a` and `c` are selected, so `a` must not fail for it: it builds alone and
/// passes.
#[test]
fn a_package_that_breaks_only_with_another_targets_feature_builds_alone() {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        "[target.a]\nrunner = 'rust'\npackages = ['a']\nlib = true\n\
         [target.b]\nrunner = 'rust'\npackages = ['b']\nfeatures = ['bx']\nlib = true\n\
         [target.c]\nrunner = 'rust'\npackages = ['c']\nlib = true\n",
    )
    .expect("config");
    write_crates(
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
    let (doc, exit) = run(&sample, &["a", "c", "--no-cache"], &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    assert_eq!(packages(&calls[0]), ["a", "b", "c"], "{calls:?}");
    assert!(calls[0].contains("--features b/bx"), "{calls:?}");
    let alone: Vec<&String> = calls[1..]
        .iter()
        .filter(|call| packages(call) == ["a"])
        .collect();
    assert_eq!(alone.len(), 1, "a built alone: {calls:?}");
    passed(&doc, "a", 1);
    assert_eq!(target(&doc, "a")["rust_build"], "alone", "{doc}");
    passed(&doc, "c", 1);
}

/// Runs `fastgate run` with `targets` in `sample`, with one queue and scratch folder for every
/// run, so a reused pass sees the same environment.
fn run_shared(sample: &Sample, queue: &Path, targets: &[&str]) -> Value {
    let root = sample.dir.path();
    let (mut cmd, _runtime) = fixture::command(root, &sample.home.path().join("fastgate"));
    let out = cmd
        .env("FASTGATE_PRIVATE_QUEUE", queue)
        .env("FG_TEST_RUNTIME", crate::common::scratch_runtime(queue))
        .arg("run")
        .args(targets)
        .args(["--json", "--no-fail-fast"])
        .output()
        .expect("run");
    let doc: Value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|err| panic!("{err}: {}", stdout(&out)));
    assert!(code(&out) <= 1, "{doc}");
    doc
}

/// Runs `targets` once, which builds them and stores the passes a later run can match, then waits
/// so the next run's look at the inputs comes well after this run's.
fn warm(sample: &Sample, queue: &Path, targets: &[&str]) -> Value {
    let doc = run_shared(sample, queue, targets);
    std::thread::sleep(std::time::Duration::from_secs(2));
    doc
}

fn reused(doc: &Value, name: &str) -> bool {
    !target(doc, name)["reused"].is_null()
}

/// Whether the cache drew `name`'s matching pass for a verification sample, which runs fresh.
fn sampled(doc: &Value, name: &str) -> bool {
    target(doc, name)["cache"]["state"] == "sampled"
}

/// Runs `targets` as [`run_shared`] does, and again while one of `reusing` comes back drawn for a
/// verification sample: that lookup matched a pass but ran it fresh, and the next run looks again.
fn run_reusing(sample: &Sample, queue: &Path, targets: &[&str], reusing: &[&str]) -> Value {
    let mut doc = Value::Null;
    for _ in 0..3 {
        doc = run_shared(sample, queue, targets);
        if !reusing.iter().any(|name| sampled(&doc, name)) {
            break;
        }
    }
    doc
}

/// `solo` tests `dep` in its own output folder, so it never builds with `alpha`'s group. Every
/// run below selects it, so every run has the same shape and the same environment, and only the
/// build `alpha` gets can tell its passes apart.
const SOLO: &str =
    "[target.solo]\nrunner = 'rust'\npackages = ['dep']\ntarget-dir = 'target-solo'\n";

/// The workspace with every target declaring its inputs, so passes are kept and reused, and with
/// `solo`.
fn cached() -> Sample {
    let sample = workspace("cache-inputs = 'declared'\n");
    let root = sample.dir.path();
    let config = fs::read_to_string(root.join("fastgate.toml")).expect("config");
    fs::write(
        root.join("fastgate.toml"),
        format!("{config}{SOLO}cache-inputs = 'declared'\n"),
    )
    .expect("solo");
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

/// The pass `alpha` stored from its group's call, which turns `dep`'s `extra` on, is reused by the
/// next group run but never by a run that builds `alpha` alone, where `extra` is off.
#[test]
fn a_pass_from_the_group_call_is_never_reused_by_an_alone_build() {
    let sample = cached();
    expect_extra(&sample);
    commit(sample.dir.path());
    let queue = tempfile::tempdir_in("/dev/shm").expect("queue");
    let first = warm(&sample, queue.path(), &["alpha", "beta", "solo"]);
    passed(&first, "alpha", 1);
    assert_eq!(target(&first, "alpha")["rust_build"], "group", "{first}");
    let again = run_reusing(
        &sample,
        queue.path(),
        &["alpha", "beta", "solo"],
        &["alpha"],
    );
    assert!(reused(&again, "alpha"), "the same group call: {again}");
    let alone = run_reusing(&sample, queue.path(), &["alpha", "solo"], &["solo"]);
    assert!(reused(&alone, "solo"), "the same environment: {alone}");
    assert!(
        !reused(&alone, "alpha") && !sampled(&alone, "alpha"),
        "an alone build matched the group's pass: {alone}"
    );
    assert_eq!(target(&alone, "alpha")["status"], "failed", "{alone}");
    assert_eq!(target(&alone, "alpha")["rust_build"], "alone", "{alone}");
}

/// The pass `alpha` stored alone, with `extra` off, is never reused by a group run.
#[test]
fn a_pass_from_an_alone_build_is_never_reused_by_the_group_call() {
    let sample = cached();
    let queue = tempfile::tempdir_in("/dev/shm").expect("queue");
    let first = warm(&sample, queue.path(), &["alpha", "solo"]);
    passed(&first, "alpha", 1);
    assert_eq!(target(&first, "alpha")["rust_build"], "alone", "{first}");
    let again = run_reusing(&sample, queue.path(), &["alpha", "solo"], &["alpha"]);
    assert!(reused(&again, "alpha"), "the same alone call: {again}");
    let grouped = run_reusing(&sample, queue.path(), &["alpha", "beta", "solo"], &["solo"]);
    assert!(reused(&grouped, "solo"), "the same environment: {grouped}");
    assert!(
        !reused(&grouped, "alpha") && !sampled(&grouped, "alpha"),
        "a group build matched alpha's pass built alone: {grouped}"
    );
    assert_eq!(target(&grouped, "alpha")["status"], "failed", "{grouped}");
    assert_eq!(
        target(&grouped, "alpha")["rust_build"],
        "group",
        "{grouped}"
    );
}
