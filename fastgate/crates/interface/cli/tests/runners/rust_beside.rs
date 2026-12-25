//! A check that names its programs, beside one that tests its package with Cargo's default ones,
//! takes its tests from that one's build, so Cargo compiles the package once for both. It builds
//! alone where that build may lack one of its tests, and in every run without the other.

use super::rust_group::{calls, packages, recording, run};
use super::rust_pool::boundary;
use crate::common::cargo::{generate_lockfile, write_workspace};
use crate::common::{Sample, assert_reused, commit, document, target, write};
use serde_json::Value;
use std::fs;

/// `core` and `app` are tested with Cargo's default programs. `core-it` and `other-it` name theirs,
/// and only `core-it` tests a package that one of the first two tests.
const GROUPS: &str = "\
core: { packages: [core] }
app: { packages: [app] }
core-it: { packages: [core], programs: [lib, it] }
other-it: { packages: [other], programs: [lib, it] }
";

/// `app` turns on `dep`'s `extra`, so a call that names `app` compiles `core` on other features of
/// `dep` than one that does not.
fn workspace() -> Sample {
    let sample = Sample::new();
    groups(&sample, GROUPS);
    crates(&sample);
    sample
}

/// Writes the boundary `rust` with these groups of tests.
fn groups(sample: &Sample, groups: &str) {
    sample.config(&[("boundaries/rust.yaml", &boundary(groups))]);
}

fn crates(sample: &Sample) {
    let root = sample.dir.path();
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
    /// How often the calls of the run's checks compiled `package`. A check that reads another's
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

    /// The packages of its one call, and whether that call names programs.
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

const ALL: [&str; 4] = ["rust.core", "rust.app", "rust.core-it", "rust.other-it"];

#[test]
fn two_checks_of_one_package_compile_it_once_after_an_edit() {
    let sample = workspace();
    let all = go(&sample, &ALL);
    assert_eq!(all.compiled("core"), 1, "{:?}", all.calls);
    edit(&sample, "after a run of every check");
    let both = go(&sample, &["rust.core", "rust.core-it"]);
    assert_eq!(both.compiled("core"), 1, "{:?}", both.calls);
    assert_eq!(both.compiled("dep"), 0, "{:?}", both.calls);
    let (named, programs) = both.one_call();
    assert_eq!(named, ["app", "core"]);
    assert!(!programs, "the members' own call: {:?}", both.calls);
    for name in ["rust.core", "rust.core-it"] {
        both.passed_two_cases(name, "group");
    }
}

/// In a folder that does not hold the members' build, one member does not compile the other
/// members' packages for a guest.
#[test]
fn one_member_and_a_guest_build_their_own_packages_in_a_cold_folder() {
    let sample = workspace();
    let both = go(&sample, &["rust.core", "rust.core-it"]);
    assert_eq!(both.calls.len(), 2, "{:?}", both.calls);
    for (call, name) in both.calls.iter().zip(["rust.core", "rust.core-it"]) {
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
        let guest = go(&sample, &["rust.core-it"]);
        assert_eq!(guest.one_call(), (vec!["core"], true));
        assert_eq!(guest.compiled("dep"), dep, "{:?}", guest.calls);
        assert_eq!(guest.compiled("core"), 1, "{:?}", guest.calls);
        guest.passed_two_cases("rust.core-it", "alone");
    }
}

/// `core`'s manifest and the programs of its group `core-it`, both changed.
fn changed(manifest: &str, programs: &str) -> Sample {
    let sample = workspace();
    let root = sample.dir.path();
    let path = root.join("core/Cargo.toml");
    let text = fs::read_to_string(&path).expect("the manifest");
    fs::write(path, format!("{text}{manifest}")).expect("the manifest");
    let named = "[core], programs: [lib, it]";
    assert!(GROUPS.contains(named));
    let changed = GROUPS.replace(named, &format!("[core], programs: [{programs}]"));
    groups(&sample, &changed);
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
    assert!(target(&doc, "rust.core-it")["reused"].is_null(), "{doc}");
    let ran = Ran { doc, calls: vec![] };
    ran.passed_two_cases("rust.core-it", build);
}

const EVERY: [&str; 3] = ["rust.core", "rust.app", "rust.core-it"];

/// Each build has a pass of its own, which answers the runs that make that build and no other. The
/// members' call can leave out the library's own tests, so every run of the guest then builds alone.
#[test]
fn a_guests_pass_answers_only_the_runs_that_make_its_build() {
    let [sample, without] = ["# as it was\n", "[lib]\ntest = false\n"].map(|manifest| {
        let sample = changed(manifest, "lib, it");
        commit(sample.dir.path(), "the manifest");
        sample
    });
    settle();
    ran_in(kept(&sample, &EVERY), "group");
    ran_in(kept(&sample, &["rust.core-it"]), "alone");
    for names in [&EVERY[2..], &EVERY] {
        assert_reused(&kept(&sample, names), &["rust.core-it"]);
    }

    ran_in(kept(&without, &EVERY), "alone");
    for names in [&EVERY[2..], &EVERY] {
        assert_reused(&kept(&without, names), &["rust.core-it"]);
    }
}

/// With one member of several, the build folder decides, and the run has no build folder yet when it
/// looks for passes. So no pass answers the guest, whichever build made it, and the member keeps its
/// own.
#[test]
fn a_guest_beside_one_member_runs_each_time() {
    let sample = workspace();
    settle();
    let names = ["rust.core", "rust.core-it"];
    ran_in(kept(&sample, &names), "alone");
    let again = kept(&sample, &names);
    assert_reused(&again, &["rust.core"]);
    let why = target(&again, "rust.core-it")["cache"]["why"].as_str();
    let why = why.expect("a reason").to_owned();
    assert!(why.contains("the build folder decides"), "{why}");
    ran_in(again, "alone");
}

/// Where the config decides, the guest's pass answers too.
#[test]
fn a_guest_beside_one_member_keeps_its_pass_where_the_config_says_which_build() {
    let told = ["group", "alone"].map(|one_target| {
        let sample = Sample::new();
        let config = crate::common::bounded(format!(
            "[rust.test]\none-target = '{one_target}'\n\
             [target.core]\nrunner = 'rust'\npackages = ['core']\n\
             [target.app]\nrunner = 'rust'\npackages = ['app']\n\
             [target.core-it]\nrunner = 'rust'\npackages = ['core']\nlib = true\ntest = ['it']\n"
        ));
        write(sample.dir.path(), "fastgate.toml", &config);
        crates(&sample);
        (sample, one_target)
    });
    settle();
    let names = ["core", "core-it"];
    for (sample, build) in told {
        let doc = kept(&sample, &names);
        let guest = target(&doc, "core-it");
        assert!(guest["reused"].is_null(), "{doc}");
        assert_eq!(guest["cases"]["passed"], 2, "{doc}");
        assert_eq!(guest["rust_build"], build, "{doc}");
        assert_reused(&kept(&sample, &names), &names);
    }
}

/// Runs, one after the other, in a workspace where a test of `core-it` passes on one state of the
/// feature that `app` turns on. The last run answers from the passes of those before it.
struct Order {
    /// Whether the test needs the feature on.
    on: bool,
    runs: &'static [&'static [&'static str]],
}

impl Order {
    /// A workspace whose test of `core-it` needs one state of the feature.
    fn workspace(&self) -> Sample {
        let sample = workspace();
        let root = sample.dir.path();
        groups(
            &sample,
            &format!("{GROUPS}other: {{ packages: [other] }}\n"),
        );
        let needs = if self.on { "" } else { "!" };
        let test = format!("#[test]\nfn it() {{ assert!({needs}core::on()); }}\n");
        write(root, "core/tests/it.rs", &test);
        commit(root, "a test that needs one state of the feature");
        sample
    }

    /// The last run is red as one that reuses nothing is, for the whole check and for the cases of
    /// a filter.
    #[track_caller]
    fn holds(&self) {
        let filters = [&[][..], &["--filter", "it"]];
        let samples = filters.map(|_| self.workspace());
        settle();
        for (sample, filter) in samples.iter().zip(filters) {
            let (last, before) = self.runs.split_last().expect("a run");
            for names in before {
                kept(sample, names);
            }
            let words = [last, filter].concat();
            let answer = kept(sample, &words);
            let fresh = judged(sample, &words).doc;
            for doc in [&fresh, &answer] {
                let row = target(doc, "rust.core-it");
                assert_eq!(row["status"], "failed", "{words:?}: {doc}");
            }
            assert_eq!(answer["exit_code"], fresh["exit_code"], "{words:?}");
        }
    }
}

#[test]
fn a_guests_own_pass_does_not_answer_beside_two_other_members() {
    Order {
        on: false,
        runs: &[
            &["rust.core-it"],
            &["rust.app", "rust.other", "rust.core-it"],
        ],
    }
    .holds();
}

#[test]
fn a_guests_pass_from_the_members_build_does_not_answer_it_alone() {
    Order {
        on: true,
        runs: &[
            &["rust.app", "rust.core", "rust.core-it"],
            &["rust.core-it"],
        ],
    }
    .holds();
}

#[test]
fn a_guest_keeps_the_tests_of_a_program_that_the_default_ones_leave_out() {
    let program = "[[bin]]\nname = 'tool'\npath = 'src/tool.rs'\ntest = false\n";
    let sample = changed(program, "bins, tests");
    let source = "fn main() {}\n#[test]\nfn of_the_program() {}\n";
    write(sample.dir.path(), "core/src/tool.rs", source);
    let ran = go(&sample, &EVERY);
    assert_eq!(
        target(&ran.doc, "rust.core")["cases"]["passed"],
        2,
        "{}",
        ran.doc
    );
    assert_eq!(
        target(&ran.doc, "rust.core-it")["cases"]["passed"],
        3,
        "{}",
        ran.doc
    );
}

#[test]
fn a_guest_that_names_programs_its_package_lacks_is_never_green() {
    let sample = changed("", "bins");
    let alone = judged(&sample, &["rust.core-it"]);
    let status = &target(&alone.doc, "rust.core-it")["status"];
    assert_ne!(status, "passed", "{}", alone.doc);
    let beside = judged(&sample, &EVERY);
    assert_eq!(
        &target(&beside.doc, "rust.core-it")["status"],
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
    let ran = go(&sample, &["rust.app", "rust.core-it"]);
    let guest = target(&ran.doc, "rust.core-it");
    assert_eq!(guest["cases"]["passed"], 2, "{}", ran.doc);
}
