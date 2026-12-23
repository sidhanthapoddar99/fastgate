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

/// A run of `names` that keeps its passes and answers from them.
fn kept(sample: &Sample, names: &[&str]) -> Value {
    let mut run = sample.kept_command();
    run.envs([crate::common::FIXED_QUEUE]);
    run.arg("run").args(names);
    run.args(["--json", "--no-fail-fast"]);
    document(&run.output().expect("run")).0
}

/// A source written too recently has a time that cannot be trusted yet.
fn settle() {
    std::thread::sleep(std::time::Duration::from_secs(3));
}

/// `core-it` ran and passed its two cases in a build of this mode.
fn ran_in(doc: Value, build: &str) {
    assert!(target(&doc, "core-it")["reused"].is_null(), "{doc}");
    let ran = Ran { doc, calls: vec![] };
    ran.passed_two_cases("core-it", build);
}

const EVERY: [&str; 3] = ["core", "app", "core-it"];

/// Each build has a pass of its own, which answers the runs that make that build and no other. The
/// members' call can leave out the library's own tests, so every run of the guest then builds alone.
#[test]
fn a_guests_pass_answers_only_the_runs_that_make_its_build() {
    let sample = changed("# as it was\n", "lib = true\ntest = ['it']");
    commit(sample.dir.path(), "the manifest");
    settle();
    ran_in(kept(&sample, &EVERY), "group");
    ran_in(kept(&sample, &["core-it"]), "alone");
    for names in [&EVERY[2..], &EVERY] {
        assert_reused(&kept(&sample, names), &["core-it"]);
    }

    let sample = changed("[lib]\ntest = false\n", "lib = true\ntest = ['it']");
    commit(sample.dir.path(), "the manifest");
    settle();
    ran_in(kept(&sample, &EVERY), "alone");
    for names in [&EVERY[2..], &EVERY] {
        assert_reused(&kept(&sample, names), &["core-it"]);
    }
}

/// With one member of several, the build folder decides, and the run has no build folder yet when it
/// looks for passes. So no pass answers the guest, whichever build made it, and the member keeps its
/// own. Where the config decides, the guest's pass answers too.
#[test]
fn a_guest_beside_one_member_runs_each_time_unless_the_config_says_which_build() {
    let sample = workspace();
    settle();
    let names = ["core", "core-it"];
    ran_in(kept(&sample, &names), "alone");
    let again = kept(&sample, &names);
    assert_reused(&again, &["core"]);
    let why = target(&again, "core-it")["cache"]["why"].as_str();
    let why = why.expect("a reason").to_owned();
    assert!(why.contains("the build folder decides"), "{why}");
    ran_in(again, "alone");

    for (one_target, build) in [("group", "group"), ("alone", "alone")] {
        let sample = workspace();
        let rust = format!("[rust.test]\none-target = '{one_target}'\n{TARGETS}");
        let config = crate::common::bounded(rust);
        write(sample.dir.path(), "fastgate.toml", &config);
        commit(sample.dir.path(), "the config");
        settle();
        ran_in(kept(&sample, &names), build);
        assert_reused(&kept(&sample, &names), &names);
    }
}

/// Runs, one after the other, in a workspace where a test of `core-it` passes on one state of the
/// feature that `app` turns on. The last run answers from the passes of those before it.
struct Order {
    rust: &'static str,
    /// Whether the test needs the feature on.
    on: bool,
    runs: &'static [&'static [&'static str]],
    ends: &'static str,
}

impl Order {
    /// The last run says of `core-it` what a run that reuses nothing says, for the whole target and
    /// for the cases of a filter.
    #[track_caller]
    fn holds(&self) {
        for filter in [&[][..], &["--filter", "it"]] {
            let sample = workspace();
            let root = sample.dir.path();
            let more = "[target.other]\nrunner = 'rust'\npackages = ['other']\n";
            let config = crate::common::bounded(format!("{}{TARGETS}{more}", self.rust));
            write(root, "fastgate.toml", &config);
            let needs = if self.on { "" } else { "!" };
            let test = format!("#[test]\nfn it() {{ assert!({needs}core::on()); }}\n");
            write(root, "core/tests/it.rs", &test);
            commit(root, "a test that needs one state of the feature");
            settle();
            let (last, before) = self.runs.split_last().expect("a run");
            for names in before {
                kept(&sample, names);
            }
            let words = [last, filter].concat();
            let answer = kept(&sample, &words);
            let fresh = judged(&sample, &words).doc;
            for doc in [&fresh, &answer] {
                let row = target(doc, "core-it");
                assert_eq!(row["status"], self.ends, "{words:?}: {doc}");
            }
            assert_eq!(answer["exit_code"], fresh["exit_code"], "{words:?}");
        }
    }
}

#[test]
fn a_guests_own_pass_does_not_answer_beside_two_other_members() {
    Order {
        rust: "",
        on: false,
        runs: &[&["core-it"], &["app", "other", "core-it"]],
        ends: "failed",
    }
    .holds();
}

#[test]
fn a_guests_own_pass_does_not_answer_where_the_folder_holds_the_members_build() {
    Order {
        rust: "",
        on: false,
        runs: &[&["core-it"], &["app", "core"], &["app", "core-it"]],
        ends: "failed",
    }
    .holds();
}

#[test]
fn a_guests_pass_from_the_members_build_does_not_answer_it_alone() {
    Order {
        rust: "",
        on: true,
        runs: &[&["app", "core", "core-it"], &["core-it"]],
        ends: "failed",
    }
    .holds();
}

#[test]
fn a_guests_pass_beside_two_other_members_does_not_answer_it_alone() {
    Order {
        rust: "",
        on: true,
        runs: &[&["app", "other", "core-it"], &["core-it"]],
        ends: "failed",
    }
    .holds();
}

#[test]
fn a_guests_own_pass_does_not_answer_where_the_config_asks_for_the_members_build() {
    Order {
        rust: "[rust.test]\none-target = 'group'\n",
        on: false,
        runs: &[&["core-it"], &["app", "core-it"]],
        ends: "failed",
    }
    .holds();
}

/// In a folder that does not hold the members' build, one member and a guest each build alone.
#[test]
fn a_guest_beside_one_member_in_a_cold_folder_ends_as_it_does_alone() {
    Order {
        rust: "",
        on: false,
        runs: &[&["core-it"], &["app", "core-it"]],
        ends: "passed",
    }
    .holds();
    Order {
        rust: "",
        on: true,
        runs: &[&["app", "core-it"], &["core-it"]],
        ends: "failed",
    }
    .holds();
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
