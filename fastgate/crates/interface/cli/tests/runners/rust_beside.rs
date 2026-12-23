//! A target that names its kinds, beside one that tests its package with Cargo's default kinds,
//! takes its tests from that one's build, so Cargo compiles the package once for both. It builds
//! alone where that build may lack one of its tests, and in every run without the other.

use super::rust_group::{calls, packages, recording, run};
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, assert_reused, commit, document, target, write};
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

/// What one run of `names` said, and the packages of each `cargo test --no-run` call it made.
struct Ran {
    doc: Value,
    calls: Vec<String>,
}

/// A run that reuses nothing, whatever its verdict.
fn judged(sample: &Sample, names: &[&str]) -> Ran {
    let tools = tempfile::tempdir().expect("tools");
    let path = recording(tools.path());
    let words: Vec<&str> = names.iter().copied().chain(["--no-cache"]).collect();
    let (doc, _) = run(sample, &words, &path);
    let calls = calls(tools.path());
    Ran { doc, calls }
}

fn go(sample: &Sample, names: &[&str]) -> Ran {
    let ran = judged(sample, names);
    assert_eq!(ran.doc["exit_code"], 0, "{}", ran.doc);
    ran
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

    /// Whether `name` is green with two cases from a build of this mode.
    fn passed_two_cases(&self, name: &str, build: &str) {
        let row = target(&self.doc, name);
        assert_eq!(row["status"], "passed", "{name}: {}", self.doc);
        assert_eq!(row["cases"]["passed"], 2, "{name}: {}", self.doc);
        assert_eq!(row["rust_build"], build, "{name}: {}", self.doc);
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
        both.passed_two_cases(name, "group");
    }
}

/// In a folder that does not hold the members' build, one member does not compile the other
/// members' packages for a guest.
#[test]
fn one_member_and_a_guest_build_their_own_packages_in_a_cold_folder() {
    let sample = workspace();
    let both = go(&sample, &["core", "core-it"]);
    assert_eq!(both.calls.len(), 2, "{:?}", both.calls);
    for (call, name) in both.calls.iter().zip(["core", "core-it"]) {
        assert_eq!(packages(call), ["core"], "{:?}", both.calls);
        both.passed_two_cases(name, "alone");
    }
}

/// The first run compiles `dep` for the features of `core` alone, and no later one does.
#[test]
fn a_guest_without_a_member_builds_its_own_package_alone() {
    let sample = workspace();
    go(&sample, &ALL);
    for (note, dep) in [("first", 1), ("second", 0)] {
        edit(&sample, note);
        let guest = go(&sample, &["core-it"]);
        assert_eq!(guest.one_call(), (vec!["core"], true));
        assert_eq!(guest.compiled("dep"), dep, "{:?}", guest.calls);
        assert_eq!(guest.compiled("core"), 1, "{:?}", guest.calls);
        guest.passed_two_cases("core-it", "alone");
    }
}

/// `core`'s manifest and its target `core-it`, both changed.
fn changed(manifest: &str, guest: &str) -> Sample {
    let sample = workspace();
    let root = sample.dir.path();
    let path = root.join("core/Cargo.toml");
    let text = fs::read_to_string(&path).expect("the manifest");
    fs::write(path, format!("{text}{manifest}")).expect("the manifest");
    let named = "packages = ['core']\nlib = true\ntest = ['it']\n";
    assert!(TARGETS.contains(named));
    let targets = TARGETS.replace(named, &format!("packages = ['core']\n{guest}\n"));
    let config = crate::common::bounded(targets);
    write(root, "fastgate.toml", &config);
    sample
}

/// The members' call can leave out the library's own tests, so the guest then builds them alone.
/// Its pass says which build it came from, and every run of the guest asks for either.
#[test]
fn a_guests_pass_from_either_build_is_reused_beside_a_member_and_alone() {
    for (manifest, build) in [
        ("# as it was\n", "group"),
        ("[lib]\ntest = false\n", "alone"),
    ] {
        let sample = changed(manifest, "lib = true\ntest = ['it']");
        commit(sample.dir.path(), "the manifest");
        let go = |names: &[&str]| {
            let mut run = sample.kept_command();
            run.envs([crate::common::FIXED_QUEUE]);
            run.arg("run").args(names);
            run.args(["--json", "--no-fail-fast"]);
            let (doc, exit) = document(&run.output().expect("run"));
            assert_eq!(exit, 0, "{doc}");
            doc
        };
        let every = ["core", "app", "core-it"];
        let doc = go(&every);
        let first = Ran { doc, calls: vec![] };
        first.passed_two_cases("core-it", build);
        // A source written too recently has a time that cannot be trusted yet.
        std::thread::sleep(std::time::Duration::from_secs(3));
        for names in [&every[2..], &every] {
            assert_reused(&go(names), &["core-it"]);
        }
    }
}

#[test]
fn a_guest_keeps_the_tests_of_a_program_that_the_default_kinds_leave_out() {
    let program = "[[bin]]\nname = 'tool'\npath = 'src/tool.rs'\ntest = false\n";
    let sample = changed(program, "bins = true\ntests = true");
    let source = "fn main() {}\n#[test]\nfn of_the_program() {}\n";
    write(sample.dir.path(), "core/src/tool.rs", source);
    let ran = go(&sample, &["core", "app", "core-it"]);
    assert_eq!(
        target(&ran.doc, "core")["cases"]["passed"],
        2,
        "{}",
        ran.doc
    );
    assert_eq!(
        target(&ran.doc, "core-it")["cases"]["passed"],
        3,
        "{}",
        ran.doc
    );
}

#[test]
fn a_guest_that_names_programs_its_package_lacks_is_never_green() {
    let sample = changed("", "bins = true");
    let alone = judged(&sample, &["core-it"]);
    let status = &target(&alone.doc, "core-it")["status"];
    assert_ne!(status, "passed", "{}", alone.doc);
    let beside = judged(&sample, &["core", "app", "core-it"]);
    assert_eq!(
        &target(&beside.doc, "core-it")["status"],
        status,
        "{}",
        beside.doc
    );
}

#[test]
fn a_broken_test_that_a_guest_does_not_name_never_fails_it() {
    let sample = workspace();
    go(&sample, &ALL);
    write(sample.dir.path(), "core/tests/broken.rs", "fn broken( {}\n");
    // The members' call tests `core` too. `core` itself would fail and stop the run.
    let ran = go(&sample, &["app", "core-it"]);
    let guest = target(&ran.doc, "core-it");
    assert_eq!(guest["cases"]["passed"], 2, "{}", ran.doc);
}
