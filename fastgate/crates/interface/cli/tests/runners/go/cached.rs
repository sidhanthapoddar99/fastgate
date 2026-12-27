//! When Go answers a package from its saved result, and what fastgate makes of the answer.

use super::{GO, config, project, run};
use crate::common::{Sample, code, write};
use serde_json::{Value, json};

/// A package no other test has, so no other test saves its result first.
fn named(name: &str, body: &str) -> Sample {
    project(&format!(
        "package fixture\nimport (\"testing\"; \"time\")\nfunc Test{name}(t *testing.T) {{ {body} }}\nvar _ = time.Now\n"
    ))
}

fn passes(sample: &Sample, args: &[&str]) -> Value {
    let (doc, exit) = run(sample, sample.dir.path(), args, &[]);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    doc["targets"][0]["cached_by_go"].clone()
}

#[test]
fn an_unchanged_package_is_not_run_again_at_any_width() {
    let sample = named("Unchanged", "time.Sleep(60 * time.Millisecond)");
    let one = json!({"packages": 1, "cases": 1});
    assert_eq!(passes(&sample, &[]), Value::Null);
    assert_eq!(passes(&sample, &[]), one);
    config(&sample, &GO.replace("parallel: true", "parallel: false"));
    assert_eq!(passes(&sample, &[]), one);
    // Its time is of the first run, and the history holds it once.
    let (times, out) = sample.json(&["times", "go.unit"]);
    assert_eq!(code(&out), 0, "{times}");
    assert_eq!(times["cases"][0]["runs"], 1, "{times}");

    // A saved time above a new warning threshold does not cost another run.
    config(&sample, &format!("{GO}case-limit: 30ms\n"));
    assert_eq!(passes(&sample, &[]), one);
}

#[test]
fn a_run_that_reuses_nothing_and_a_rerun_of_one_case_are_real_runs() {
    let sample = named("Real", "");
    assert_eq!(passes(&sample, &[]), Value::Null);
    assert_eq!(passes(&sample, &["--no-cache"]), Value::Null);
    let one = ["--case", "example.test/fixture TestReal"];
    assert_eq!(passes(&sample, &one), Value::Null);
    assert_eq!(passes(&sample, &one), Value::Null);
    assert_ne!(passes(&sample, &[]), Value::Null);
}

#[test]
fn a_changed_package_runs_and_the_others_do_not() {
    let sample = named("Leaf", "");
    let dir = sample.dir.path();
    let other = "package other\nimport \"testing\"\nfunc TestOther(t *testing.T) {}\n";
    write(dir, "other/other_test.go", other);
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    write(
        dir,
        "other/other_test.go",
        &other.replace("{}", "{ t.Fatal() }"),
    );
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    assert_eq!(doc["targets"][0]["cached_by_go"]["packages"], 1, "{doc}");
}

/// The modules run in workers of their own, and the check's row counts what Go answered in each.
#[test]
fn a_check_of_two_modules_counts_what_go_answered_in_both() {
    let sample = named("Split", "");
    let dir = sample.dir.path();
    write(dir, "peer/go.mod", "module example.test/peer\n\ngo 1.24\n");
    let peer = "package peer\nimport \"testing\"\nfunc TestSplitPeer(t *testing.T) {}\n";
    write(dir, "peer/peer_test.go", peer);
    config(&sample, &format!("{GO}root: ['.', peer]\n"));
    let cached = || {
        let (doc, exit) = run(&sample, dir, &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["targets"][0]["parts"].as_array().unwrap().len(), 2);
        doc["targets"][0]["cached_by_go"].clone()
    };
    assert_eq!(cached(), Value::Null);
    assert_eq!(cached(), json!({"packages": 2, "cases": 2}));
}

mod service;

#[test]
fn service_guard_keeps_ordinary_substring_results() {
    let sample = named("Selected", "");
    let args = ["--filter", "Select"];
    assert_eq!(passes(&sample, &args), Value::Null);
    assert_eq!(passes(&sample, &args), json!({"packages": 1, "cases": 1}));
}

/// A new checkout can plan both calls immediately. Its packages can have changed since the
/// other checkout ran, so only the current list may decide which ones have to run fresh.
#[test]
fn a_new_worktree_uses_the_mixed_hint_but_rechecks_the_packages() {
    let sample = project(PLAIN);
    sample.machine("cpu=4");
    let dir = sample.dir.path();
    let reader = r#"package reader
import ("os/exec"; "testing")
func TestInput(t *testing.T) {
    data, err := exec.Command("cat", "input").Output()
    if err != nil || string(data) != "good" { t.Fatal("child saw bad input") }
}
"#;
    write(dir, "reader/reader_test.go", reader);
    write(dir, "reader/input", "good");
    crate::common::commit(dir, "Two packages");
    let (seed, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{seed}");

    let tmp = tempfile::tempdir().unwrap();
    let tree = tmp.path().join("new");
    let path = tree.to_str().unwrap();
    crate::common::git(dir, &["worktree", "add", "-q", "--detach", path]);
    write(&tree, "reader/input", "bad");
    let (doc, exit) = run(&sample, &tree, &["--no-fail-fast"], &[]);
    assert_eq!(exit, 1, "{doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    let log = std::fs::read_to_string(doc["targets"][0]["log"].as_str().unwrap()).unwrap();

    // No ordinary package remains. A stale hint must fall back to the full selection.
    std::fs::remove_file(tree.join("fixture_test.go")).unwrap();
    let (only, exit) = run(&sample, &tree, &[], &[]);
    assert_eq!(exit, 1, "{only}");
    assert_eq!(only["cases"]["failed"], 1, "{only}");
    assert!(log.contains("1 packages run fresh beside 1"), "{log}");
}

/// The two test binaries must meet at the pipe. With the original wildcard command the shim
/// leaves both alone and there is no meeting. The limit only bounds a broken handshake.
#[test]
fn a_warm_wide_package_runs_beside_the_packages_go_can_answer() {
    let sample = project(PLAIN);
    sample.machine("cpu=4");
    let dir = sample.dir.path();
    let tmp = tempfile::tempdir().unwrap();
    let pipe = tmp.path().join("pipe");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let path = paired_go(tmp.path());
    let run = |exit| {
        let out = sample
            .kept_command()
            .env("PATH", &path)
            .env("GOCACHE", crate::common::go_seed::cache(sample.home.path()))
            .env_remove("GOCACHEPROG")
            .args(["run", "go.unit", "--json", "--limit", "30s"])
            .output()
            .unwrap();
        let (doc, code) = crate::common::document(&out);
        assert_eq!(code, exit, "{doc}");
        doc
    };
    write(dir, "wide/wide_test.go", WIDE);
    write(dir, "other/other_test.go", PLAIN);
    run(0);
    std::fs::remove_file(tmp.path().join("whole")).unwrap();
    write(dir, "fixture_test.go", READER);
    let doc = run(0);
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    assert_eq!(doc["targets"][0]["cached_by_go"]["packages"], 1, "{doc}");
    assert!(tmp.path().join("pipe.ok").exists());
    assert!(!run(0)["targets"][0]["reused"].is_null());
    let broken = WIDE.replace("// fail", "t.Fatal()");
    let edited = READER.replace("TestRead", "TestAgain");
    write(dir, "wide/wide_test.go", &broken);
    write(dir, "fixture_test.go", &edited);
    let doc = run(1);
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
}

const PLAIN: &str = "package fixture\nimport \"testing\"\nfunc TestQuiet(t *testing.T) {}\n";
const READER: &str = r#"package fixture
import ("os"; "testing")
func TestRead(t *testing.T) {
    if p := os.Getenv("PAIR"); p != "" {
        b, err := os.ReadFile(p)
        if err != nil || string(b) != "met" { t.Fatal(err) }
        if err := os.WriteFile(p + ".ok", b, 0600); err != nil { t.Fatal(err) }
    }
}
"#;
const WIDE: &str = r#"package wide
import ("os"; "os/exec"; "testing")
func TestWrite(t *testing.T) {
    if err := exec.Command("true").Run(); err != nil { t.Fatal(err) }
    if p := os.Getenv("PAIR"); p != "" {
        if err := os.WriteFile(p, []byte("met"), 0600); err != nil { t.Fatal(err) }
    }
    // fail
}
"#;

fn paired_go(root: &std::path::Path) -> String {
    let body = format!(
        r#"if [ "$1" = test ]; then
    case " $* " in
        *" ./... "*) touch '{0}/whole' ;;
        *) if [ ! -f '{0}/whole' ]; then export PAIR='{0}/pipe'; fi ;;
    esac
fi"#,
        root.display()
    );
    crate::common::fixture::shim(root, "go", &body)
}

/// A target with only ordinary packages should still start Go while it asks what they import.
#[test]
fn ordinary_packages_do_not_wait_for_the_import_list() {
    let sample = project(PLAIN);
    sample.machine("cpu=4");
    let tmp = tempfile::tempdir().unwrap();
    let pipe = tmp.path().join("ready");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.unwrap().success());
    let body = format!(
        r#"if [ -f '{0}/arm' ]; then
    case "$*" in
        list*XTestImports*) cat '{0}/ready' > '{0}/met' ;;
        test*) echo started > '{0}/ready' ;;
    esac
fi"#,
        tmp.path().display()
    );
    let path = crate::common::fixture::shim(tmp.path(), "go", &body);
    let dir = sample.dir.path();
    let check = || {
        let (doc, exit) = run(&sample, dir, &["--limit", "15s"], &[("PATH", &path)]);
        assert_eq!(exit, 0, "{doc}");
    };
    write(dir, "other/other_test.go", PLAIN);
    check();
    write(tmp.path(), "arm", "");
    write(dir, "fixture_test.go", &PLAIN.replace("Quiet", "New"));
    check();
    assert_eq!(std::fs::read(tmp.path().join("met")).unwrap(), b"started\n");
}
