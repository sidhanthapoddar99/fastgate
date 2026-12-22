//! The passes of the units that always run. Only a gate with nothing else to run answers from one,
//! and whatever a command could have read in the checkout makes the unit run again.

use super::gate_look::{kept, stored};
use super::{Sample, Value, fs};
use crate::analysis::gate::packages::{LOCK, served_list};
use crate::common::{assert_json_exit, conforms, git};
use std::path::PathBuf;

mod marks;

const GATE: [&str; 3] = ["gate", "--all", "--json"];

/// A project with a check and a test target that always run. Each notes its runs in a folder
/// outside the checkout, and is red while that folder holds a file `red`.
struct Always {
    sample: Sample,
    outside: tempfile::TempDir,
}

impl Always {
    fn new() -> Self {
        Self::asking("", "")
    }

    /// The same project, whose units first run `ask`, where `{at}` is the folder outside, and a
    /// script of `lines`.
    fn asking(ask: &str, lines: &str) -> Self {
        Self::needing("", "", (ask, lines))
    }

    /// The same project again, with the lines `needs` in each unit and `steps` after them.
    fn needing(needs: &str, steps: &str, (ask, lines): (&str, &str)) -> Self {
        let outside = tempfile::tempdir().unwrap();
        let at = outside.path().display();
        let unit = |name: &str, more: &str| {
            format!(
                "\n[target.{name}]\nboundary = 'lane-style'\nrunner = 'command'\n{more}command = ['/bin/sh', '-c', 'echo ran >> {at}/{name}; test ! -e {at}/red']\ncache-inputs = 'never'\n"
            )
        };
        let units = unit("scan", &format!("rung = 'check'\n{needs}")) + &unit("probe", needs);
        let ask = ask.replace("{at}", &at.to_string());
        let units = units.replace("'echo ran", &format!("'{ask}echo ran"));
        let steps = steps.replace("{at}", &at.to_string());
        let sample = stored(&(units + &steps));
        sample.write(".gitignore", "target/\nprivate/\n");
        sample.write("private/list.txt", "one\n");
        sample.write("ask.sh", lines);
        crate::common::commit(sample.dir.path(), "ignore a folder");
        let always = Self { sample, outside };
        // The first gate may build, which moves ignored files under the units. The second does not.
        always.gate(0);
        always.gate(0);
        always
    }

    /// Writes a file of the checkout, and the folders it needs.
    fn write(&self, path: &str, text: &str) {
        let path = self.sample.dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn json(&self, args: &[&str], exit: i32) -> Value {
        assert_json_exit(&kept(&self.sample, args).output().unwrap(), exit)
    }

    fn gate(&self, exit: i32) -> Value {
        self.json(&GATE, exit)
    }

    /// How often each unit ran.
    fn runs(&self) -> [usize; 2] {
        ["scan", "probe"].map(|name| {
            let ran = fs::read_to_string(self.outside.path().join(name));
            ran.map_or(0, |ran| ran.lines().count())
        })
    }

    /// Asserts that the next gate answers everything from passes.
    fn at_once(&self, why: &str) -> Value {
        let before = self.runs();
        let doc = self.gate(0);
        assert_eq!(self.runs(), before, "{why}: {doc:#}");
        assert!(doc["lease"].is_null(), "{why}: {doc:#}");
        doc
    }

    /// Asserts that the next gate runs both units.
    fn runs_again(&self, why: &str) {
        let before = self.runs();
        let doc = self.gate(0);
        assert_eq!(self.runs(), before.map(|ran| ran + 1), "{why}: {doc:#}");
        assert!(doc["always_run_reused"].is_null(), "{why}: {doc:#}");
    }

    fn red(&self) -> PathBuf {
        self.outside.path().join("red")
    }
}

#[test]
fn an_unchanged_gate_answers_for_the_units_that_always_run_and_says_so() {
    let always = Always::new();
    let doc = always.at_once("nothing changed");
    conforms(&always.sample, &["gate"], &doc);
    let said = &doc["always_run_reused"];
    let mut named = said["targets"].as_array().unwrap().clone();
    named.sort_by_key(|target| target["name"].to_string());
    assert_eq!(named.len(), 2, "{doc:#}");
    for (target, name) in named.iter().zip(["probe", "scan"]) {
        assert_eq!(target["name"], name, "{doc:#}");
        assert!(target["started_ms"].as_i64() > Some(1_600_000_000_000));
        let line = said["line"].as_str().unwrap();
        assert!(line.contains(&format!("{name} (")), "{line}");
    }
    let text = kept(&always.sample, &GATE[..2]).output().unwrap();
    let text = String::from_utf8(text.stdout).unwrap();
    for part in [
        "reused though they always run",
        "s ago)",
        "--no-cache runs everything",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert!(!text.contains("ago ago"), "{text}");

    // Every other command runs them as before, and a plain run keeps no pass of them.
    let before = always.runs();
    always.json(&["run", "scan", "probe", "--json"], 0);
    assert_eq!(always.runs(), before.map(|ran| ran + 1));
    always.json(&["gate", "--all", "--no-cache", "--json"], 0);
    assert_eq!(always.runs(), before.map(|ran| ran + 2));
}

/// After each change the units run again, and the gate after that answers from their new passes.
fn each_makes_the_units_run_again(always: &Always, moves: &[(&str, &dyn Fn())]) {
    always.at_once("nothing changed");
    for (why, change) in moves {
        change();
        always.runs_again(why);
        always.at_once(why);
    }
}

#[test]
fn a_file_a_command_could_read_makes_a_unit_that_always_runs_run_again() {
    let always = Always::new();
    let write = |path: &str, text: &str| always.write(path, text);
    let moves: [(&str, &dyn Fn()); 5] = [
        ("an ignored file", &|| write("private/list.txt", "two\n")),
        ("a new ignored file", &|| write("private/deep/new.txt", "")),
        // No other target's key holds these two.
        ("an ignored log", &|| write("private/run.log", "a line\n")),
        ("a program in Cargo's folder", &|| {
            write("target/debug/helper", "#!/bin/sh\n")
        }),
        ("a file no unit names", &|| write("unread.txt", "text\n")),
    ];
    each_makes_the_units_run_again(&always, &moves);
}

#[test]
fn what_git_would_answer_makes_a_unit_that_always_runs_run_again() {
    let always = Always::new();
    let root = always.sample.dir.path();
    let moves: [(&str, &dyn Fn()); 4] = [
        ("Git's attributes", &|| {
            always.write(".git/info/attributes", "*.rs -diff\n")
        }),
        ("a setting of Git", &|| {
            git(root, &["config", "diff.renames", "false"])
        }),
        ("a tag", &|| git(root, &["tag", "seen"])),
        ("a branch named like a folder of Git", &|| {
            git(root, &["branch", "logs/secret"]);
        }),
    ];
    each_makes_the_units_run_again(&always, &moves);
}

#[test]
fn what_git_reads_elsewhere_makes_a_unit_that_always_runs_run_again() {
    let always = Always::new();
    let shared = always.outside.path().join("shared");
    let moves: [(&str, &dyn Fn()); 3] = [
        ("a linked file of Git", &|| {
            fs::write(&shared, "one\n").unwrap();
            let exclude = always.sample.dir.path().join(".git/info/exclude");
            let _ = fs::remove_file(&exclude);
            std::os::unix::fs::symlink(&shared, exclude).unwrap();
        }),
        ("what that link leads to", &|| {
            fs::write(&shared, "# two\n").unwrap();
        }),
        ("the objects of another repository", &|| {
            let objects = always.outside.path().display();
            always.write(".git/objects/info/alternates", &format!("{objects}\n"));
        }),
    ];
    each_makes_the_units_run_again(&always, &moves);
}

#[test]
fn a_red_run_ends_the_pass_of_a_unit_that_always_runs() {
    let always = Always::new();
    let runs: [&[&str]; 3] = [
        &["run", "scan", "probe", "--json"],
        &["run", "scan", "probe", "--no-cache", "--json"],
        &["gate", "--all", "--no-cache", "--json"],
    ];
    for args in runs {
        always.at_once("before the red run");
        fs::write(always.red(), "").unwrap();
        always.json(args, 1);
        fs::remove_file(always.red()).unwrap();
        // The red gate stops at the test rung, so the check's own pass may still hold there.
        let before = always.runs();
        let doc = always.gate(0);
        assert!(doc["lease"].is_string(), "{args:?}: {doc:#}");
        assert!(always.runs()[1] > before[1], "{args:?}: {doc:#}");
    }
}

/// The red run is in another worktree of the project, where every file has other times.
#[test]
fn a_red_run_in_another_worktree_ends_the_pass_too() {
    let always = Always::new();
    let beside = tempfile::tempdir().unwrap();
    let other = beside.path().join("other");
    let root = always.sample.dir.path();
    git(
        root,
        &["worktree", "add", "-q", "--detach", other.to_str().unwrap()],
    );
    always.at_once("a new worktree changes nothing here");
    fs::write(always.red(), "").unwrap();
    let args = ["run", "scan", "probe", "--json"];
    let red = kept(&always.sample, &args).current_dir(&other).output();
    assert_json_exit(&red.unwrap(), 1);
    fs::remove_file(always.red()).unwrap();
    always.runs_again("a red run in another worktree");
}

/// The check that always runs keeps its green pass, and it hides neither a red unit nor a red
/// verdict about the packages, however often the gate is asked.
#[test]
fn a_red_gate_stays_red_on_every_repeat_although_the_passes_are_there() {
    let always = Always::new();
    let root = always.sample.dir.path();
    always.sample.write("notes/layout.txt", "bad\n");
    for _ in 0..3 {
        let doc = always.gate(1);
        assert_eq!(doc["rungs"][3]["status"], "failed", "{doc:#}");
        assert!(doc["always_run_reused"].is_null(), "{doc:#}");
    }
    always.sample.write("notes/layout.txt", "ok\n");

    let (_osv, address) = served_list();
    let mut refresh = kept(&always.sample, &["vulnerabilities", "refresh"]);
    let refresh = refresh.envs([("FASTGATE_ADVISORIES", address.as_str())]);
    let read = refresh.env("no_proxy", "127.0.0.1").output().unwrap();
    assert!(read.status.success(), "{read:?}");
    always.sample.write("beside/Cargo.lock", LOCK);
    let config = crate::common::project_text(root.join("fastgate.toml")).unwrap();
    let config = config + "\n[vulnerabilities]\nfail-on = \"high\"\n";
    crate::common::write_project(root.join("fastgate.toml"), config).unwrap();
    crate::common::commit(root, "a rule for the packages");
    always.gate(1);
    let before = always.runs();
    for _ in 0..3 {
        let doc = always.gate(1);
        assert!(doc["lease"].is_null(), "{doc:#}");
        assert!(!doc["always_run_reused"].is_null(), "{doc:#}");
        let line = doc["vulnerabilities"]["line"].as_str().unwrap();
        assert!(line.contains("GHSA-web1"), "{line}");
    }
    assert_eq!(always.runs(), before);
}

/// Something else has to run, so the units that always run do too.
#[test]
fn a_gate_with_work_left_runs_the_units_that_always_run() {
    let always = Always::new();
    let source = always.sample.dir.path().join("src/lib.rs");
    let text = fs::read_to_string(&source).unwrap();
    fs::write(&source, format!("{text}\n// a comment\n")).unwrap();
    always.runs_again("an edit of the code");
}

/// A target that asks a tool for the tests that failed last, so no pass answers for it.
const BLOCKER: &str = "\n[target.other]\nboundary = 'lane-style'\nrunner = 'command'\ncommand = ['/bin/sh', '-c', 'sh ask.sh; true']\ncache-inputs = 'never'\n";
const LAST_FAILED: &str = "if test -e nowhere; then pytest --lf; fi\n";

/// One unit that no pass can answer for makes the others run too, although nothing moved. The gate
/// says which one it was, and the others do not claim that they have no pass.
#[test]
fn a_gate_names_the_unit_that_keeps_the_others_from_their_day_old_passes() {
    let other = format!("{BLOCKER}rung = 'check'\n");
    let always = Always::needing("", &other, ("", LAST_FAILED));
    let before = always.runs();
    let doc = always.gate(0);
    assert_eq!(always.runs(), before.map(|ran| ran + 1), "{doc:#}");
    conforms(&always.sample, &["gate"], &doc);
    let again = &doc["always_run_again"];
    assert_eq!(again["because"], serde_json::json!(["other"]), "{doc:#}");
    let mut named = again["targets"].as_array().unwrap().clone();
    named.sort_by_key(Value::to_string);
    assert_eq!(named, ["probe", "scan"], "{doc:#}");
    let line = again["line"].as_str().unwrap();
    assert!(line.contains("Here other had to"), "{line}");
    let rungs = doc["rungs"].as_array().unwrap();
    let check = rungs.iter().find(|rung| rung["name"] == "check").unwrap();
    let units = check["details"]["commands"]["targets"].as_array().unwrap();
    let scan = units.iter().find(|unit| unit["name"] == "scan");
    let scan = scan.unwrap_or_else(|| panic!("{check:#}"));
    let why = scan["cache"]["why"].as_str().unwrap();
    assert!(
        why.contains("only a gate with nothing else to run"),
        "{why}"
    );

    // The test target fails, so the rung after it never runs: nothing there ran again.
    fs::write(always.red(), "").unwrap();
    let doc = always.gate(1);
    assert!(doc["always_run_again"].is_null(), "{doc:#}");
    fs::remove_file(always.red()).unwrap();
    always.gate(0);

    // After an edit no pass matches, so nothing kept these two from one.
    always.sample.write("unread.txt", "text\n");
    let doc = always.gate(0);
    assert!(doc["always_run_again"].is_null(), "{doc:#}");
}

#[test]
fn a_gate_names_a_test_target_that_keeps_the_others_from_their_day_old_passes() {
    let always = Always::needing("", BLOCKER, ("", LAST_FAILED));
    let doc = always.gate(0);
    let again = &doc["always_run_again"];
    assert_eq!(again["because"], serde_json::json!(["other"]), "{doc:#}");
    assert_eq!(again["targets"], serde_json::json!(["probe"]), "{doc:#}");
}

/// What a script asks Git is in the pass's key, and what it asks a container engine is what the
/// pass's day is for. Words that only name a command that shows the last failure choose no test.
const ASKS: &str = r#"row() { :; }
row "fastgate last --failed" "the last failure again"
git diff --name-only HEAD > /dev/null
git merge-base HEAD HEAD > /dev/null
if test -e nowhere; then docker ps; ssh nowhere true; fi
"#;
const ASK: &str = "git status --short > /dev/null; sh ask.sh; ";

#[test]
fn a_unit_that_asks_git_and_a_container_engine_is_answered_until_the_checkout_moves() {
    let always = Always::asking(ASK, ASKS);
    always.at_once("nothing changed");
    let root = always.sample.dir.path();
    let write = |text: &str| fs::write(root.join("unread.txt"), text).unwrap();
    let moves: [(&str, &dyn Fn()); 6] = [
        ("a new file", &|| write("one\n")),
        ("a changed index", &|| git(root, &["add", "unread.txt"])),
        ("a commit", &|| git(root, &["commit", "-qm", "a file"])),
        ("an edit", &|| write("two\n")),
        ("another branch", &|| {
            git(root, &["switch", "-qc", "beside"])
        }),
        ("a removed file", &|| {
            fs::remove_file(root.join("unread.txt")).unwrap();
        }),
    ];
    for (why, change) in moves {
        change();
        always.runs_again(why);
        always.at_once(why);
    }
}

/// A green run of the tests that failed last says nothing about the others.
#[test]
fn a_unit_that_may_choose_its_tests_by_the_last_run_is_never_answered() {
    let always = Always::asking("sh ask.sh; ", "if test -e nowhere; then pytest --lf; fi\n");
    always.runs_again("nothing changed");
    always.runs_again("nothing changed again");
}

/// Nothing can answer for such a unit in a run that only keeps its pass, so the look before the
/// queue leaves it out. The look of the whole checkout costs a large project the most of all.
#[test]
fn a_run_that_only_keeps_the_pass_does_not_look_for_one_before_the_queue() {
    let always = Always::new();
    let doc = always.json(&["run", "scan", "probe", "--keeps-always", "--json"], 0);
    let stages = doc["stages"].as_array().unwrap();
    let looks = |process: &str| {
        let snapshot = |row: &&Value| row["name"] == "cache_before_snapshot";
        let rows = stages.iter().filter(snapshot);
        rows.filter(|row| row["process"] == process).count()
    };
    assert_eq!(looks("starter"), 0, "{doc:#}");
    assert_eq!(looks("coordinator"), 2, "{doc:#}");
}

/// An ignored link can lead to a folder outside the checkout, whose files a command reads through it.
#[test]
fn a_file_behind_an_ignored_link_to_a_folder_makes_a_unit_that_always_runs_run_again() {
    let always = Always::new();
    let beside = always.outside.path().join("beside");
    fs::create_dir(&beside).unwrap();
    fs::write(beside.join("list.txt"), "one\n").unwrap();
    let link = always.sample.dir.path().join("private/beside");
    std::os::unix::fs::symlink(&beside, link).unwrap();
    always.runs_again("the link");
    always.at_once("the link");
    fs::write(beside.join("list.txt"), "two\n").unwrap();
    always.runs_again("a file behind the link");
}

/// A version manager leaves a program `go` that answers nothing on a machine without Go. A script
/// that names Go only for a project with a `go.mod` starts none, so the unit runs, also when the
/// gate has one thread and reads the script in the process that starts the unit.
#[test]
fn a_script_that_only_mentions_go_runs_beside_a_go_that_does_not_answer() {
    let script = "if test -f modules/go.mod; then\n  go list ./...\nfi\n";
    let always = Always::asking("sh ask.sh; ", script);
    let bin = tempfile::tempdir().unwrap();
    crate::common::write_script(&bin.path().join("go"), "#!/bin/sh\nexit 1\n");
    let path = std::env::var("PATH").unwrap();
    let path = format!("{}:{path}", bin.path().display());
    let file = always.sample.dir.path().join("fastgate.toml");
    let config = fs::read_to_string(&file).unwrap();
    for cpu in ["1", "4"] {
        let shared = config.replace("cpu = \"2\"", &format!("cpu = \"{cpu}\""));
        fs::write(&file, shared).unwrap();
        crate::common::commit(always.sample.dir.path(), "its share");
        let mut gate = kept(&always.sample, &GATE);
        gate.env("PATH", &path).env_remove("GOFLAGS");
        let doc = assert_json_exit(&gate.output().unwrap(), 0);
        let said = doc.to_string();
        assert!(said.contains("without changing GOFLAGS"), "{cpu}: {doc:#}");
    }
}

/// The warning about a computed program name offers `cache-inputs = "never"`, which these units
/// already set.
#[test]
fn a_unit_that_always_runs_is_not_told_to_set_what_it_sets() {
    let always = Always::asking("sh ask.sh; ", "tool=true\n\"$tool\" --version\n");
    always.sample.write("changed.txt", "one");
    let doc = always.gate(0);
    assert!(
        !doc.to_string().contains("computes a program name"),
        "{doc:#}"
    );
}
