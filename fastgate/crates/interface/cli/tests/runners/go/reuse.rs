//! When a whole Go target reuses its pass, so `go test` does not start at all.

use super::{CONFIG, project};
use crate::common::manager::Manager;
use crate::common::{Sample, commit, document, git, target, write};
use serde_json::Value;
use std::fs;
use std::path::Path;

/// Passes while the file that `cat` prints and the one built into the program say `good`.
const TEST: &str = r#"package fixture
import (_ "embed"; "os/exec"; "strings"; "testing")
//go:embed dist/app.txt
var app string
func TestGood(t *testing.T) {
    said, err := exec.Command("cat", "data.txt").Output()
    if err != nil || strings.TrimSpace(string(said)) != "good" || app != "good" { t.Fatal(string(said), app) }
}
"#;

fn reusing(config: &str) -> Sample {
    let sample = project(TEST);
    let dir = sample.dir.path();
    write(dir, "fastgate.toml", &crate::common::bounded(config));
    // The template's ignored settings are in the main checkout alone, so it would differ.
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("removed");
    write(dir, ".gitignore", "/dist/\n");
    write(dir, "dist/app.txt", "good");
    write(dir, "data.txt", "good");
    commit(dir, "the files of the test");
    sample
}

/// Whether the run in `dir` reused the target's pass, which must end with `exit`.
#[track_caller]
fn reused(sample: &Sample, dir: &Path, exit: i32) -> (bool, Value) {
    let mut command = sample.kept_command();
    for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
        command.env_remove(name);
    }
    let out = command
        .env("GOCACHE", crate::common::go_seed::cache(sample.home.path()))
        .current_dir(dir)
        .args(["run", "go", "--json"])
        .output();
    let (doc, code) = document(&out.expect("run fastgate"));
    assert_eq!(code, exit, "{doc}");
    (!target(&doc, "go")["reused"].is_null(), doc)
}

#[test]
fn an_unchanged_module_reuses_its_pass_in_every_worktree() {
    let sample = reusing(CONFIG);
    let dir = sample.dir.path();
    let (first, doc) = reused(&sample, dir, 0);
    assert!(!first, "{doc}");
    let (second, doc) = reused(&sample, dir, 0);
    assert!(second, "{doc}");
    let beside = tempfile::tempdir().expect("a folder");
    let tree = beside.path().join("linked");
    let path = tree.to_str().expect("a plain path");
    git(dir, &["worktree", "add", "-q", "--detach", path]);
    write(&tree, "dist/app.txt", "good");
    let (there, doc) = reused(&sample, &tree, 0);
    assert!(there, "{doc}");
}

/// The starter's look at the stored passes keys a Go target as its worker would, so an unchanged
/// module ends before the queue: it writes no ticket and takes no width.
#[test]
fn an_unchanged_module_is_answered_before_the_queue() {
    let sample = reusing(CONFIG);
    let dir = sample.dir.path();
    let (first, doc) = reused(&sample, dir, 0);
    assert!(!first, "{doc}");
    let seq = sample.runtime().join("fastgate/queue/v5/seq");
    let before = fs::read_to_string(&seq).expect("the first run asked the queue");
    let (second, doc) = reused(&sample, dir, 0);
    assert!(second, "{doc}");
    let after = fs::read_to_string(&seq).expect("the queue's numbers");
    assert_eq!(after, before, "the look left the target to a worker: {doc}");
    assert_eq!(doc["width"], 0, "{doc}");
}

/// Go's own saved results see neither a file that only a child process opens nor, through the
/// stored pass of the whole target, one that Git ignores.
#[test]
fn a_file_that_a_child_process_opens_and_an_ignored_embedded_one_miss() {
    let sample = reusing(CONFIG);
    let dir = sample.dir.path();
    assert!(!reused(&sample, dir, 0).0);
    assert!(reused(&sample, dir, 0).0);
    for path in ["data.txt", "dist/app.txt"] {
        write(dir, path, "bad");
        let (found, doc) = reused(&sample, dir, 1);
        assert!(!found, "{path}: {doc}");
        write(dir, path, "good");
        let (found, doc) = reused(&sample, dir, 0);
        assert!(found, "{path}: {doc}");
    }
}

#[test]
fn a_module_outside_the_checkout_runs_fresh_with_its_reason() {
    let sample = reusing(CONFIG);
    let dir = sample.dir.path();
    let beside = tempfile::tempdir().expect("a folder");
    write(
        beside.path(),
        "go.mod",
        "module example.test/far\n\ngo 1.24\n",
    );
    write(beside.path(), "far.go", "package far\nconst Good = true\n");
    let far = beside.path().display();
    let module = format!(
        "module example.test/fixture\n\ngo 1.24\n\nrequire example.test/far v0.0.0\n\n\
         replace example.test/far => {far}\n"
    );
    write(dir, "go.mod", &module);
    let uses = "package fixture\nimport (\"testing\"; \"example.test/far\")\n\
                func TestFar(t *testing.T) { if !far.Good { t.Fatal() } }\n";
    fs::write(dir.join("far_test.go"), uses).expect("a test");
    for _ in 0..2 {
        let (found, doc) = reused(&sample, dir, 0);
        assert!(!found, "{doc}");
        let why = target(&doc, "go")["cache"]["why"].to_string();
        assert!(why.contains("outside the"), "{why}");
    }
}

/// A test reads an ignored file that the config names, so the pass's record holds its revision.
/// Another program then puts other bytes there with its size and modification time kept, which
/// Go's saved result cannot tell apart, so the next run must not take Go's answer.
#[test]
#[cfg(target_os = "linux")]
fn a_recorded_file_changed_with_its_size_and_time_kept_is_not_answered_by_go() {
    let sample = project(
        "package fixture\nimport (\"os\"; \"testing\")\nfunc TestRecorded(t *testing.T) {\n\
         text, err := os.ReadFile(\"fixtures/data.txt\")\n\
         if err != nil || string(text) != \"good\" { t.Fatal(err, string(text)) }\n}\n",
    );
    let dir = sample.dir.path();
    let named = CONFIG.replace(
        "parallel = true",
        "parallel = true\nreads = ['fixtures/data.txt']",
    );
    write(dir, "fastgate.toml", &crate::common::bounded(named));
    fs::remove_dir_all(dir.join(".fastgate-settings")).expect("removed");
    write(dir, ".gitignore", "/fixtures/\n");
    write(dir, "fixtures/data.txt", "good");
    commit(dir, "a test that reads an ignored file");
    let data = dir.join("fixtures/data.txt");
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
    let keep = |path: &Path| {
        let file = fs::File::options()
            .write(true)
            .open(path)
            .expect("the file");
        file.set_modified(old).expect("an old time");
    };
    keep(&data);
    let (found, doc) = reused(&sample, dir, 0);
    assert!(!found, "{doc}");
    let why = target(&doc, "go")["cache"]["why"].to_string();
    assert!(why.contains("was stored"), "{doc}");
    fs::write(&data, "evil").expect("other bytes");
    keep(&data);
    let (found, doc) = reused(&sample, dir, 1);
    assert!(!found, "{doc}");
}

/// The questions to Go answer the same, and only the settings of the `wrap` say another value.
#[test]
fn another_value_that_the_wrap_sets_runs_the_target_again() {
    let manager = Manager::new("FLAVOUR=one");
    let wrap = format!("runner = 'go'\n{}\n", manager.wrap());
    let sample = reusing(&CONFIG.replace("runner = 'go'\n", &wrap));
    let dir = sample.dir.path();
    assert!(!reused(&sample, dir, 0).0);
    let (second, doc) = reused(&sample, dir, 0);
    assert!(second, "{doc}");
    manager.sets("FLAVOUR=two");
    let (third, doc) = reused(&sample, dir, 0);
    assert!(!third, "{doc}");
}
