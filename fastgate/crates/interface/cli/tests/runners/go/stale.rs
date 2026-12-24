//! Changes that Go does not see when it looks for a saved result. Each test breaks an input after a
//! pass, and the next run must fail. A quiet package beside it shows that saved results are in use.

use super::{project, run};
use crate::common::{Sample, fixture, git, write};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// A module whose package `reader` has `test`, and a package that never changes.
fn module(test: &str) -> Sample {
    let sample = project("package fixture\nimport \"testing\"\nfunc TestQuiet(t *testing.T) {}\n");
    write(sample.dir.path(), "reader/reader_test.go", test);
    sample
}

/// Runs the target until Go answers the quiet package, and gives the last report.
fn pass_and_save(sample: &Sample) -> Value {
    for _ in 0..4 {
        let (doc, exit) = run(sample, sample.dir.path(), &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        if doc["targets"][0]["cached_by_go"].is_object() {
            return doc;
        }
    }
    panic!("Go never answered from a saved result");
}

fn fails(sample: &Sample) {
    let (doc, exit) = run(sample, sample.dir.path(), &[], &[]);
    assert_eq!(exit, 1, "the broken file must fail the test: {doc}");
    assert_eq!(doc["cases"]["failed"], 1, "{doc}");
}

#[cfg(unix)]
fn age(path: &Path) {
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let file = fs::File::options().write(true).open(path).expect("file");
    file.set_modified(old).expect("an old time");
}

#[test]
fn a_file_that_only_a_child_process_opened() {
    let sample = module(
        r#"package reader
import ("os"; "os/exec"; "testing")
func TestParent(t *testing.T) {
    if os.Getenv("READER_CHILD") == "1" {
        text, err := os.ReadFile("data.txt")
        if err != nil || string(text) != "good" { os.Exit(1) }
        os.Exit(0)
    }
    child := exec.Command(os.Args[0], "-test.run=^TestParent$")
    child.Env = append(os.Environ(), "READER_CHILD=1")
    if out, err := child.CombinedOutput(); err != nil { t.Fatal(err, string(out)) }
}"#,
    );
    let data = sample.dir.path().join("reader/data.txt");
    fs::write(&data, "good").expect("data");
    let doc = pass_and_save(&sample);
    assert_eq!(doc["targets"][0]["cached_by_go"]["packages"], 1, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    fs::write(&data, "evil").expect("break the data");
    fails(&sample);
}

#[test]
fn a_file_outside_the_module() {
    let sample = module(
        r#"package reader
import ("os"; "testing")
func TestOutside(t *testing.T) {
    text, err := os.ReadFile("../../shared/data.txt")
    if err != nil || string(text) != "good" { t.Fatal(err, string(text)) }
}"#,
    );
    // The module moves into a folder of the checkout, so its neighbour is outside it.
    let dir = sample.dir.path();
    fs::create_dir(dir.join("module")).expect("module folder");
    for part in ["go.mod", "fixture_test.go", "reader"] {
        fs::rename(dir.join(part), dir.join("module").join(part)).expect("move");
    }
    write(dir, "go.work", "go 1.24\n\nuse ./module\n");
    let config = crate::common::project_text(dir.join("fastgate.toml")).expect("config");
    let config = config.replace(
        "parallel = true",
        "parallel = true\npackages = ['./module/...']",
    );
    crate::common::write_project(dir.join("fastgate.toml"), config).expect("config");
    write(dir, "shared/data.txt", "good");
    pass_and_save(&sample);
    write(dir, "shared/data.txt", "evil");
    fails(&sample);
}

#[test]
#[cfg(unix)]
fn a_file_changed_with_its_size_and_time_kept() {
    let sample = module(
        r#"package reader
import ("os"; "testing")
func TestKept(t *testing.T) {
    text, err := os.ReadFile("data.txt")
    if err != nil || string(text) != "good" { t.Fatal(err, string(text)) }
}"#,
    );
    let data = sample.dir.path().join("reader/data.txt");
    fs::write(&data, "good").expect("data");
    age(&data);
    let kept = fs::metadata(&data)
        .and_then(|meta| meta.modified())
        .expect("time");
    // The last status change is told apart from this one by its time.
    let doc = pass_and_save(&sample);
    assert_eq!(doc["targets"][0]["cached_by_go"]["packages"], 2, "{doc}");
    fs::write(&data, "evil").expect("break the data");
    let file = fs::File::options().write(true).open(&data).expect("data");
    file.set_modified(kept).expect("the same time");
    fails(&sample);
}

#[test]
fn a_file_changed_while_the_tests_ran() {
    let sample = module(
        r#"package reader
import ("os"; "path/filepath"; "testing"; "time")
func TestDuring(t *testing.T) {
    text, err := os.ReadFile("data.txt")
    if err != nil || string(text) != "good" { t.Fatal(err, string(text)) }
    // The outer test made the folder that says where to wait.
    gate, err := os.ReadFile("gate")
    if err != nil { return }
    os.WriteFile(filepath.Join(string(gate), "read"), nil, 0o600)
    for range 600 {
        if _, err := os.Lstat(filepath.Join(string(gate), "changed")); err == nil { return }
        time.Sleep(50 * time.Millisecond)
    }
    t.Fatal("nothing changed the file")
}"#,
    );
    let dir = sample.dir.path();
    let gate = tempfile::tempdir().expect("gate");
    write(dir, "reader/data.txt", "good");
    write(dir, "reader/gate", gate.path().to_str().expect("text"));
    let exit = std::thread::scope(|scope| {
        let first = scope.spawn(|| run(&sample, dir, &[], &[]));
        wait_for(&gate.path().join("read"));
        write(dir, "reader/data.txt", "evil");
        // Go saves no result that read a younger file than this.
        std::thread::sleep(std::time::Duration::from_secs(3));
        fs::write(gate.path().join("changed"), "").expect("go on");
        first.join().expect("first run")
    });
    assert_eq!(exit.1, 0, "the test read the good file: {}", exit.0);
    fails(&sample);
}

/// What the tests read is then not known, so no saved result counts.
#[test]
fn nothing_when_go_cannot_say_what_the_tests_are_built_from() {
    let sample = module("package reader\nimport \"testing\"\nfunc TestUnknown(t *testing.T) {}\n");
    let tools = tempfile::tempdir().expect("tools");
    let path = fixture::shim(tools.path(), "go", "[ \"$1\" = list ] && exit 1");
    for _ in 0..2 {
        let (doc, exit) = run(&sample, sample.dir.path(), &[], &[("PATH", &path)]);
        assert_eq!(exit, 0, "{doc}");
        assert_eq!(doc["cases"]["passed"], 2, "{doc}");
        assert!(doc["targets"][0]["cached_by_go"].is_null(), "{doc}");
    }
}

fn wait_for(path: &Path) {
    for _ in 0..1200 {
        if path.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!("{} never appeared", path.display());
}

#[test]
fn a_file_git_does_not_list_is_still_checked_by_go() {
    let sample = module(
        r#"package reader
import ("os"; "testing")
func TestIgnored(t *testing.T) {
    text, err := os.ReadFile("data.txt")
    if err != nil || string(text) != "good" { t.Fatal(err, string(text)) }
}"#,
    );
    let dir = sample.dir.path();
    write(dir, ".gitignore", "data.txt\n");
    git(dir, &["add", ".gitignore"]);
    write(dir, "reader/data.txt", "good");
    pass_and_save(&sample);
    write(dir, "reader/data.txt", "wrong size");
    fails(&sample);
}
