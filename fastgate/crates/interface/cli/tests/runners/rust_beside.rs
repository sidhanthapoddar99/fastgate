//! A target that names its kinds takes its tests from the build of the targets that test its package
//! with Cargo's default kinds, so Cargo compiles the package once for both.

use super::rust_group::{calls, packages, recording, run};
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, commit, target, write};
use serde_json::Value;
use std::fs;

/// `core` and `app` are tested with Cargo's default kinds. `core-it` and `other-it` name theirs, and
/// only `core-it` tests a package that one of the first two tests.
const TARGETS: &str = "
[target.core]
runner = 'rust'
packages = ['core']
[target.app]
runner = 'rust'
packages = ['app']
[target.core-it]
runner = 'rust'
packages = ['core']
lib = true
test = ['it']
[target.other-it]
runner = 'rust'
packages = ['other']
lib = true
test = ['it']
";

/// `app` turns on `dep`'s `extra`, so a call that names `app` compiles `core` on other features of
/// `dep` than one that does not.
fn workspace() -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    write(root, "fastgate.toml", &crate::common::bounded(TARGETS));
    write(root, ".gitignore", "/target\n");
    let on_dep = "[dependencies]\ndep = { path = '../dep' }\n";
    let app = "[dependencies]\ndep = { path = '../dep', features = ['extra'] }\n";
    let extra = "pub fn extra() -> bool { cfg!(feature = \"extra\") }\n";
    let own = "pub fn on() -> bool { dep::extra() }\n#[test]\nfn unit() {}\n";
    write_workspace(
        root,
        &[
            ("dep", "[features]\nextra = []\n", extra),
            ("core", on_dep, own),
            ("app", app, "#[test]\nfn app() { assert!(dep::extra()); }\n"),
            ("other", "", "#[test]\nfn unit() {}\n"),
        ],
    );
    for name in ["core", "other"] {
        write(
            root,
            &format!("{name}/tests/it.rs"),
            "#[test]\nfn it() {}\n",
        );
    }
    generate_lockfile(root);
    commit(root, "a workspace");
    sample
}

/// What one green run of `names` said, and the packages of each `cargo test --no-run` call it made.
struct Ran {
    doc: Value,
    calls: Vec<String>,
}

fn go(sample: &Sample, names: &[&str]) -> Ran {
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let words: Vec<&str> = names.iter().copied().chain(["--no-cache"]).collect();
    let (doc, exit) = run(sample, &words, &path);
    assert_eq!(exit, 0, "{doc}");
    let calls = calls(tools.path());
    Ran { doc, calls }
}

impl Ran {
    /// How often the calls of the run's targets compiled `package`. A target that reads another's
    /// call back has that call's output in its log too.
    fn compiled(&self, package: &str) -> usize {
        let line = format!("Compiling {package} v");
        let targets = self.doc["targets"].as_array().expect("the targets");
        let logs = targets
            .iter()
            .map(|row| row["log"].as_str().expect("a log"));
        logs.map(|log| fs::read_to_string(log).expect("the log"))
            .filter(|log| !log.contains("reused this run's Cargo build"))
            .map(|log| log.matches(&line).count())
            .sum()
    }

    /// The packages of its one call, and whether that call names kinds.
    fn one_call(&self) -> (Vec<&str>, bool) {
        let [call] = self.calls.as_slice() else {
            panic!("not one call: {:?}", self.calls);
        };
        let mut named = packages(call);
        named.sort_unstable();
        (named, call.contains("--lib") || call.contains("--test "))
    }

    fn passed_two_cases_from_the_group(&self, name: &str) {
        let row = target(&self.doc, name);
        assert_eq!(row["cases"]["passed"], 2, "{name}: {}", self.doc);
        assert_eq!(row["rust_build"], "group", "{name}: {}", self.doc);
    }
}

fn edit(sample: &Sample, note: &str) {
    let core = sample.dir.path().join("core/src/lib.rs");
    let text = fs::read_to_string(&core).expect("core's library");
    fs::write(core, format!("{text}// {note}\n")).expect("the edit");
}

const ALL: [&str; 4] = ["core", "app", "core-it", "other-it"];

#[test]
fn two_targets_of_one_package_compile_it_once_after_an_edit() {
    let sample = workspace();
    let all = go(&sample, &ALL);
    assert_eq!(all.compiled("core"), 1, "{:?}", all.calls);
    edit(&sample, "after a run of every target");
    let both = go(&sample, &["core", "core-it"]);
    assert_eq!(both.compiled("core"), 1, "{:?}", both.calls);
    assert_eq!(both.compiled("dep"), 0, "{:?}", both.calls);
    let (named, kinds) = both.one_call();
    assert_eq!(named, ["app", "core"]);
    assert!(!kinds, "the members' own call: {:?}", both.calls);
    for name in ["core", "core-it"] {
        both.passed_two_cases_from_the_group(name);
    }
}

/// The build folder holds what `core-it` needs with the features of the members' build, so a call
/// for its own package alone would compile `dep` and `core` a second time.
#[test]
fn a_guest_that_runs_alone_keeps_the_features_of_the_build_it_took_its_tests_from() {
    let sample = workspace();
    go(&sample, &ALL);
    edit(&sample, "before a run of the guest alone");
    let guest = go(&sample, &["core-it"]);
    assert_eq!(guest.compiled("dep"), 0, "{:?}", guest.calls);
    assert_eq!(guest.compiled("core"), 1, "{:?}", guest.calls);
    assert_eq!(guest.one_call(), (vec!["app", "core"], true));
    guest.passed_two_cases_from_the_group("core-it");
}

#[test]
fn a_guest_of_an_empty_build_folder_builds_its_own_package_alone() {
    let sample = workspace();
    let guest = go(&sample, &["core-it"]);
    assert_eq!(guest.one_call(), (vec!["core"], true));
    assert_eq!(target(&guest.doc, "core-it")["rust_build"], "alone");
}
