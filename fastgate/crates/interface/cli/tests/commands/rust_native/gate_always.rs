//! The passes of the units that always run. Only a gate with nothing else to run answers from one,
//! and whatever a command could have read in the checkout makes the unit run again.

use super::gate_look::{every_rung, kept, sample_as};
use super::{MAIN, Sample, Value, fs};
use crate::analysis::gate::packages::{LOCK, served_list};
use crate::common::kinds::kind;
use crate::common::{assert_json_exit, conforms, git};
use std::path::PathBuf;

mod marks;

const GATE: [&str; 2] = ["run", "--json"];
/// The same over the uncommitted changes.
const DELTA: [&str; 4] = ["run", "--delta", "HEAD", "--json"];
const SCAN: &str = "style.scan";
const PROBE: &str = "style.probe";

/// A project with a check and a test that always run. Each notes its runs in a folder
/// outside the checkout, and is red while that folder holds a file `red`.
struct Always {
    sample: Sample,
    outside: tempfile::TempDir,
}

/// What such a project has beside the two units. `{at}` is the folder outside.
#[derive(Default)]
struct Beside<'a> {
    /// What each unit runs first.
    ask: &'a str,
    /// The script `ask.sh`.
    lines: &'a str,
    /// Another check of the boundary `style`, as a line of its `custom`.
    check: &'a str,
    /// The recipe `made`, which both units need.
    recipe: Option<&'a str>,
}

impl Always {
    fn new() -> Self {
        Self::beside(&Beside::default())
    }

    /// The same project, whose units first run `ask`, and a script of `lines`.
    fn asking(ask: &str, lines: &str) -> Self {
        Self::beside(&Beside {
            ask,
            lines,
            ..Beside::default()
        })
    }

    fn beside(beside: &Beside<'_>) -> Self {
        let outside = tempfile::tempdir().unwrap();
        let at = outside.path().display().to_string();
        let placed = |text: &str| text.replace("{at}", &at);
        let ask = placed(beside.ask);
        let needs = beside.recipe.map_or("", |_| ", recipes: [made]");
        // Without `reads` nobody knows what they open, so they always run.
        let unit = |name: &str, kind: &str| {
            format!(
                "  {name}: {{ type: {kind}, run: [/bin/sh, -c, \
                 '{ask}echo ran >> {at}/{name}; test ! -e {at}/red']{needs} }}\n"
            )
        };
        let units = unit("scan", "check") + &unit("probe", "test");
        let mut config = every_rung(&(units + beside.check));
        let recipe = beside.recipe.map(placed);
        config.extend(recipe.map(|text| ("recipes/made.yaml".to_owned(), text)));
        let files = [
            (".gitignore", "target/\nprivate/\n"),
            ("private/list.txt", "one\n"),
            ("ask.sh", beside.lines),
        ];
        let sample = sample_as(&config, &files);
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
        self.answered(&GATE, why)
    }

    fn answered(&self, args: &[&str], why: &str) -> Value {
        let before = self.runs();
        let doc = self.json(args, 0);
        assert_eq!(self.runs(), before, "{why}: {doc:#}");
        assert!(doc["lease"].is_null(), "{why}: {doc:#}");
        doc
    }

    /// Asserts that the next gate runs both units.
    fn runs_again(&self, why: &str) {
        self.fresh(&GATE, why);
    }

    fn fresh(&self, args: &[&str], why: &str) {
        let before = self.runs();
        let doc = self.json(args, 0);
        assert_eq!(self.runs(), before.map(|ran| ran + 1), "{why}: {doc:#}");
        assert!(doc["always_run_reused"].is_null(), "{why}: {doc:#}");
    }

    fn red(&self) -> PathBuf {
        self.outside.path().join("red")
    }
}

/// What the units' script asks Git is in the pass's key, and what it asks a container engine is what
/// the pass's day is for. Words that only name a command that shows the last failure choose no test.
/// It also starts a program whose name it computes.
const ASKS: &str = r#"row() { :; }
row "fastgate last --failed" "the last failure again"
git diff --name-only HEAD > /dev/null
git merge-base HEAD HEAD > /dev/null
if test -e nowhere; then docker ps; ssh nowhere true; fi
tool=true
"$tool" --version
"#;
const ASK: &str = "git status --short > /dev/null; sh ask.sh; ";

#[test]
fn an_unchanged_gate_answers_for_the_units_that_always_run_and_says_so() {
    let always = Always::asking(ASK, ASKS);
    says_what_it_reused(&always);

    // An audit says nothing of the passes, also when a unit of it is red.
    fs::write(always.red(), "").unwrap();
    let before = always.runs();
    let audit = ["check", "--reads", "style.probe", "--json"];
    kept(&always.sample, &audit).output().unwrap();
    assert_ne!(always.runs(), before, "the audit ran the unit");
    fs::remove_file(always.red()).unwrap();
    always.at_once("an audit of a red unit");

    // Every other command runs them as before, and a plain run keeps no pass of them.
    let before = always.runs();
    always.json(&["run", SCAN, PROBE, "--json"], 0);
    assert_eq!(always.runs(), before.map(|ran| ran + 1));
    always.json(&["run", "--no-cache", "--json"], 0);
    assert_eq!(always.runs(), before.map(|ran| ran + 2));
    looks_for_no_pass_that_it_only_keeps(&always);
}

/// The next gate answers everything from passes, and names each unit that always runs with the time
/// of its pass, in its document and in its text.
fn says_what_it_reused(always: &Always) {
    let doc = always.at_once("nothing changed");
    conforms(&always.sample, &["run"], &doc);
    let said = &doc["always_run_reused"];
    let mut named = said["targets"].as_array().unwrap().clone();
    named.sort_by_key(|target| target["name"].to_string());
    assert_eq!(named.len(), 2, "{doc:#}");
    for (target, name) in named.iter().zip([PROBE, SCAN]) {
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
}

/// Nothing can answer for such a unit in a run that only keeps its pass, so the look before the
/// queue leaves it out. The look of the whole checkout costs a large project the most of all.
fn looks_for_no_pass_that_it_only_keeps(always: &Always) {
    let doc = always.json(&["run", SCAN, "--keeps-always", "--json"], 0);
    let stages = doc["stages"].as_array().unwrap();
    let looks = |process: &str| {
        let snapshot = |row: &&Value| row["name"] == "cache_before_snapshot";
        let rows = stages.iter().filter(snapshot);
        rows.filter(|row| row["process"] == process).count()
    };
    assert_eq!(looks("starter"), 0, "{doc:#}");
    assert_eq!(looks("worker"), 1, "{doc:#}");
    // The warning is for a unit that keeps its passes, which this one does not.
    let said = doc.to_string();
    assert!(!said.contains("computes a program name"), "{doc:#}");
}

/// One change of each kind that the pass rests on beside the unit's own files. Every other change
/// of a checkout is a case of the crate that says what the checkout holds.
#[test]
fn what_a_command_could_read_makes_a_unit_that_always_runs_run_again() {
    let always = Always::new();
    let root = always.sample.dir.path();
    // An ignored link can lead to a folder outside the checkout, whose files a command reads
    // through it.
    let beside = always.outside.path().join("beside");
    fs::create_dir(&beside).unwrap();
    fs::write(beside.join("list.txt"), "one\n").unwrap();
    std::os::unix::fs::symlink(&beside, root.join("private/beside")).unwrap();
    always.runs_again("an ignored link");
    let moves: [(&str, &dyn Fn()); 4] = [
        ("a file behind the link", &|| {
            fs::write(beside.join("list.txt"), "two\n").unwrap();
        }),
        // No other target's key holds this one.
        ("an ignored log", &|| {
            always.write("private/run.log", "a line\n")
        }),
        ("a file no unit names", &|| {
            always.write("unread.txt", "text\n")
        }),
        ("a setting of Git", &|| {
            git(root, &["config", "diff.renames", "false"])
        }),
    ];
    for (why, change) in moves {
        always.at_once(&format!("before {why}"));
        change();
        always.runs_again(why);
    }
    always.at_once("after the last change");
}

/// The changes reach the format check, which looks at the changed files alone, and both units that
/// always run. A file that one of those could read makes them run again, whoever names it.
#[test]
fn a_second_run_over_the_same_changes_starts_nothing() {
    let always = Always::new();
    let root = always.sample.dir.path();
    always.write("src/child.rs", "pub fn child() {}\n// one\n");
    always.write("notes/style.txt", "ok\n\n");
    always.fresh(&DELTA, "the first run over the changes");
    let moves: [(&str, &dyn Fn()); 5] = [
        ("another edit of a changed file", &|| {
            always.write("src/child.rs", "pub fn child() {}\n// two\n");
        }),
        ("an ignored file", &|| {
            always.write("private/list.txt", "two\n");
        }),
        ("a new file that no unit names", &|| {
            always.write("unread.txt", "text\n");
        }),
        ("a mode", &|| {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::Permissions::from_mode(0o755);
            fs::set_permissions(root.join("ask.sh"), mode).unwrap();
        }),
        ("a file that is gone", &|| {
            fs::remove_file(root.join("unread.txt")).unwrap();
        }),
    ];
    for (why, change) in moves {
        let doc = always.answered(&DELTA, &format!("before {why}"));
        let lint = kind(&doc, "lint");
        let format = super::unit(&lint["targets"], "app.format");
        assert!(!format["reused"].is_null(), "{why}: {format:#}");
        assert!(!doc["always_run_reused"].is_null(), "{why}: {doc:#}");
        assert!(!doc["narrowed"].is_null(), "{why}: {doc:#}");
        change();
        always.fresh(&DELTA, why);
    }
    always.answered(&DELTA, "after the last change");
}

/// rustfmt finds none of its files among the changed ones, which is an answer that the next run
/// takes too. It hides no source that no tool checks.
#[test]
fn a_change_without_a_file_of_the_format_check_starts_nothing_again() {
    let always = Always::new();
    always.write("src/table.txt", "one\n");
    always.write("notes/style.txt", "ok\n\n");
    always.fresh(&DELTA, "the first run over the changes");
    always.answered(&DELTA, "the same changes");
    always.write("src/table.txt", "two\n");
    always.fresh(&DELTA, "another text");
    always.answered(&DELTA, "the same changes again");
    always.write("src/tool.py", "one = 1\n");
    for _ in 0..2 {
        let doc = always.json(&DELTA, 3);
        assert!(doc.to_string().contains("FG9016"), "{doc:#}");
    }
}

/// The check that always runs keeps its green pass, and it hides neither a red unit nor a red
/// verdict about the packages, however often the gate is asked.
#[test]
fn a_red_gate_stays_red_on_every_repeat_although_the_passes_are_there() {
    let always = Always::new();
    always.sample.write("notes/layout.txt", "bad\n");
    for _ in 0..2 {
        let doc = always.gate(1);
        assert_eq!(kind(&doc, "checks")["status"], "failed", "{doc:#}");
        assert!(doc["always_run_reused"].is_null(), "{doc:#}");
    }
    always.sample.write("notes/layout.txt", "ok\n");

    let (_osv, address) = served_list();
    let mut refresh = kept(&always.sample, &["vulnerabilities", "refresh"]);
    let refresh = refresh.envs([("FASTGATE_ADVISORIES", address.as_str())]);
    let read = refresh.env("no_proxy", "127.0.0.1").output().unwrap();
    assert!(read.status.success(), "{read:?}");
    always.sample.write("beside/Cargo.lock", LOCK);
    let main = format!("{MAIN}vulnerabilities: {{ fail-on: high }}\n");
    always.sample.write(".fastgate/fastgate.yaml", &main);
    crate::common::commit(always.sample.dir.path(), "a rule for the packages");
    always.gate(1);
    let before = always.runs();
    for _ in 0..2 {
        let doc = always.gate(1);
        assert!(doc["lease"].is_null(), "{doc:#}");
        assert!(!doc["always_run_reused"].is_null(), "{doc:#}");
        let line = doc["vulnerabilities"]["line"].as_str().unwrap();
        assert!(line.contains("GHSA-web1"), "{line}");
    }
    assert_eq!(always.runs(), before);
}

/// The project with a check `style.other` of this kind, which asks a tool for the tests that failed
/// last, so no pass answers for it.
fn blocked_by(kind: &str) -> Always {
    let other = format!("  other: {{ type: {kind}, run: [/bin/sh, -c, 'sh ask.sh; true'] }}\n");
    Always::beside(&Beside {
        lines: "if test -e nowhere; then pytest --lf; fi\n",
        check: &other,
        ..Beside::default()
    })
}

/// One unit that no pass can answer for makes the others run too, although nothing moved. The gate
/// says which one it was, and the others do not claim that they have no pass.
#[test]
fn a_gate_names_the_unit_that_keeps_the_others_from_their_day_old_passes() {
    let always = blocked_by("check");
    let before = always.runs();
    let doc = always.gate(0);
    assert_eq!(always.runs(), before.map(|ran| ran + 1), "{doc:#}");
    conforms(&always.sample, &["run"], &doc);
    let again = &doc["always_run_again"];
    assert_eq!(
        again["because"],
        serde_json::json!(["style.other"]),
        "{doc:#}"
    );
    let mut named = again["targets"].as_array().unwrap().clone();
    named.sort_by_key(Value::to_string);
    assert_eq!(named, [PROBE, SCAN], "{doc:#}");
    let line = again["line"].as_str().unwrap();
    assert!(line.contains("Here style.other had to"), "{line}");
    let check = kind(&doc, "checks");
    let units = check["targets"].as_array().unwrap();
    let scan = units.iter().find(|unit| unit["name"] == SCAN);
    let scan = scan.unwrap_or_else(|| panic!("{check:#}"));
    let why = scan["cache"]["why"].as_str().unwrap();
    assert!(
        why.contains("only a run of several kinds that names no check"),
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
    let always = blocked_by("test");
    let doc = always.gate(0);
    let again = &doc["always_run_again"];
    assert_eq!(
        again["because"],
        serde_json::json!(["style.other"]),
        "{doc:#}"
    );
    assert_eq!(again["targets"], serde_json::json!([PROBE]), "{doc:#}");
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
    for cpu in ["1", "4"] {
        let machine = format!("cpu={cpu} memory=512MiB");
        always.sample.machine(&machine);
        let mut gate = kept(&always.sample, &GATE);
        gate.env("PATH", &path).env_remove("GOFLAGS");
        let doc = assert_json_exit(&gate.output().unwrap(), 0);
        let said = doc.to_string();
        assert!(said.contains("without changing GOFLAGS"), "{cpu}: {doc:#}");
    }
}
