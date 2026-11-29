//! `fast-gate lint-tests` on a sample project: what it reads, the exit it claims, and its SARIF.

mod common;

use common::{Sample, code, git};
use std::fs;

const LONG_TEST: &str = "def test_a():\n    x = 1\n";

fn sample() -> Sample {
    let s = Sample::new();
    let dir = s.dir.path();
    fs::create_dir_all(dir.join("tests")).expect("tests");
    fs::write(dir.join("tests/test_a.py"), LONG_TEST).expect("a");
    fs::write(dir.join("tests/test_gone.py"), LONG_TEST).expect("gone");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "tests"]);
    git(dir, &["checkout", "-q", "-b", "work"]);
    s
}

#[test]
fn a_deleted_test_file_is_a_change_but_not_a_file_to_read() {
    let s = sample();
    fs::remove_file(s.dir.path().join("tests/test_gone.py")).expect("delete");
    let (doc, out) = s.json(&["lint-tests", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let text = doc.to_string();
    assert!(!text.contains("FG9010"), "{doc:#}");
    let (doc, out) = s.json(&["lint-tests"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert!(!doc.to_string().contains("FG9010"), "{doc:#}");
}

#[test]
fn a_test_file_that_cannot_be_read_is_not_a_pass() {
    let s = sample();
    fs::write(
        s.dir.path().join("tests/test_a.py"),
        b"def test_a():\n    x = '\xff'\n",
    )
    .expect("bytes");
    let out = s.run(&["lint-tests"]);
    assert_eq!(code(&out), 3);
}

#[test]
fn problems_come_in_path_order_whatever_the_threads() {
    let s = sample();
    for i in 0..40 {
        let path = s.dir.path().join(format!("tests/test_b{i:02}.py"));
        fs::write(path, "def test_x(:\n").expect("broken");
    }
    let (doc, _) = s.json(&["lint-tests", "--threads", "8"]);
    let places: Vec<String> = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter_map(|d| d["location"]["file"].as_str().map(str::to_owned))
        .collect();
    let mut sorted = places.clone();
    sorted.sort();
    assert!(places.len() >= 40, "{doc:#}");
    assert_eq!(places, sorted);
}

#[test]
fn a_sarif_log_marks_a_run_that_could_not_finish() {
    let s = sample();
    fs::write(s.dir.path().join("tests/test_a.py"), b"\xff\xfe").expect("bytes");
    let file = s.dir.path().join("out.sarif");
    let out = s.run(&["lint-tests", "--sarif", file.to_str().expect("utf-8")]);
    assert_eq!(code(&out), 3);
    let log: serde_json::Value =
        serde_json::from_slice(&fs::read(&file).expect("sarif")).expect("json");
    assert_eq!(
        log["runs"][0]["invocations"][0]["executionSuccessful"], false,
        "{log:#}"
    );
}

#[test]
fn sarif_cannot_replace_a_file_the_command_checks() {
    let s = sample();
    let source = s.dir.path().join("tests/test_a.py");
    let out = s.run(&["lint-tests", "--sarif", "tests/../tests/test_a.py"]);
    assert_eq!(code(&out), 2, "{}", common::stderr(&out));
    assert!(common::stderr(&out).contains("names a check input"));
    assert_eq!(
        fs::read_to_string(source).expect("the input survives"),
        LONG_TEST
    );
}

#[test]
fn a_metadata_error_is_not_treated_as_a_deleted_test() {
    let s = sample();
    let tests = s.dir.path().join("tests");
    fs::remove_dir_all(&tests).expect("replace the temporary tests directory");
    fs::write(&tests, "a file blocks access to the tracked test names").expect("replacement");
    let (doc, out) = s.json(&["lint-tests"]);
    assert_eq!(code(&out), 3, "{doc:#}");
    assert!(
        doc.to_string().contains("could not be inspected"),
        "{doc:#}"
    );
}

#[test]
fn a_deleted_looking_test_with_a_linked_parent_is_refused() {
    let s = sample();
    let tests = s.dir.path().join("tests");
    fs::remove_dir_all(&tests).expect("replace the temporary tests directory");
    std::os::unix::fs::symlink("missing-folder", tests).expect("broken link");
    let (doc, out) = s.json(&["lint-tests"]);
    assert_eq!(code(&out), 3, "{doc:#}");
    assert!(doc.to_string().contains("not a plain directory"), "{doc:#}");
}

#[test]
fn sarif_cannot_replace_the_loaded_project_configuration() {
    let s = sample();
    let config = s.dir.path().join("fast-gate.toml");
    let before = fs::read(&config).expect("existing config");
    let out = s.run(&["lint-tests", "--sarif", "fast-gate.toml"]);
    assert_eq!(code(&out), 2);
    assert_eq!(fs::read(config).expect("the config survives"), before);
}

#[test]
fn lint_tests_reports_length_warnings_through_the_command() {
    let s = sample();
    let path = s.dir.path().join("tests/test_a.py");
    fs::write(
        path,
        format!("def test_long():\n{}", "    step()\n".repeat(41)),
    )
    .expect("test");
    let (doc, out) = s.json(&["lint-tests", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let unit = &doc["units"][0];
    assert_eq!(unit["status"], "passed", "{doc:#}");
    assert_eq!(unit["findings"][0]["rule"], "test-length", "{doc:#}");
    assert_eq!(unit["findings"][0]["level"], "warning", "{doc:#}");
}

#[test]
fn changed_only_sarif_refuses_unchanged_and_staged_deleted_tracked_paths() {
    let s = sample();
    let dir = s.dir.path();
    git(dir, &["rm", "--quiet", "tests/test_gone.py"]);
    let untouched = "tests/test_a.py";
    let removed = "tests/test_gone.py";
    for output in [untouched, removed] {
        let out = s.run(&["lint-tests", "--changed", "main", "--sarif", output]);
        assert_eq!(code(&out), 2, "{}", common::stderr(&out));
        assert!(common::stderr(&out).contains("tracked project path"));
    }
    assert_eq!(
        fs::read_to_string(dir.join(untouched)).expect("source"),
        LONG_TEST
    );
    assert!(!dir.join(removed).exists());
}

#[test]
fn changed_only_sarif_refuses_a_path_deleted_since_the_base_commit() {
    let s = sample();
    let dir = s.dir.path();
    let removed = "tests/test_gone.py";
    git(dir, &["rm", "--quiet", removed]);
    git(dir, &["commit", "-q", "-m", "delete an old test"]);
    let out = s.run(&["lint-tests", "--changed", "main", "--sarif", removed]);
    assert_eq!(code(&out), 2, "{}", common::stderr(&out));
    assert!(common::stderr(&out).contains("tracked project path"));
    assert!(!dir.join(removed).exists());
}

#[test]
fn sarif_cannot_replace_the_active_index_or_linked_worktree_administration() {
    let s = sample();
    let root = s.dir.path();
    let linked = s.home.path().join("linked");
    git(
        root,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            linked.to_str().expect("path"),
        ],
    );
    let git_dir = root.join(".git/worktrees/linked");
    let normal_index = git_dir.join("index");
    let active_index = git_dir.join("temporary-index");
    fs::copy(&normal_index, &active_index).expect("hook index");
    let alias = s.home.path().join("admin-alias");
    std::os::unix::fs::symlink(&git_dir, &alias).expect("admin alias");
    for path in [
        alias.join("temporary-index"),
        root.join(".git/config"),
        linked.join(".git"),
        normal_index,
    ] {
        let before = fs::read(&path).expect("administrative file");
        let out = s.run_in(
            &linked,
            &[
                "lint-tests",
                "--changed",
                "HEAD",
                "--sarif",
                path.to_str().expect("path"),
            ],
            &[("GIT_INDEX_FILE", active_index.to_str().expect("index path"))],
        );
        assert_eq!(code(&out), 2, "{}", common::stderr(&out));
        assert!(common::stderr(&out).contains("names a Git administration path"));
        assert_eq!(
            fs::read(&path).expect("administrative file preserved"),
            before
        );
    }
}

#[test]
fn sarif_only_replaces_its_own_report_and_never_a_link_to_it() {
    let s = sample();
    let report = s.dir.path().join("out.sarif");
    let args = ["lint-tests", "--sarif", "out.sarif"];
    let foreign = r#"{"version":"2.1.0","runs":[]}"#;
    fs::write(&report, foreign).expect("foreign report");
    assert_eq!(code(&s.run(&args)), 2);
    assert_eq!(fs::read_to_string(&report).expect("report"), foreign);
    fs::remove_file(&report).expect("vacant destination");
    assert_eq!(code(&s.run(&args)), 0);
    let old = fs::read(&report).expect("fast-gate report");
    let mut padded = fs::OpenOptions::new()
        .append(true)
        .open(&report)
        .expect("report");
    let mut whitespace = std::io::Read::take(std::io::repeat(b' '), 64 * 1024 * 1024);
    std::io::copy(&mut whitespace, &mut padded).expect("large report");
    drop(padded);
    fs::write(s.dir.path().join("tests/test_a.py"), b"\xff\xfe").expect("bad input");
    assert_eq!(code(&s.run(&args)), 3);
    let new = fs::read(&report).expect("updated fast-gate report");
    assert_ne!(new, old);
    let link = s.dir.path().join("link.sarif");
    std::os::unix::fs::symlink(&report, &link).expect("link");
    assert_eq!(code(&s.run(&["lint-tests", "--sarif", "link.sarif"])), 2);
    assert!(link.is_symlink());
    assert_eq!(fs::read(&report).expect("target unchanged"), new);
}

#[test]
fn sarif_leaves_existing_endpoints_in_place() {
    use std::os::unix::fs::FileTypeExt;
    let s = sample();
    let fifo = s.dir.path().join("pipe.sarif");
    let socket = s.dir.path().join("socket.sarif");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("mkfifo")
            .success()
    );
    let _server = std::os::unix::net::UnixListener::bind(&socket).expect("socket");
    for file in [&fifo, &socket] {
        let out = s.run(&["lint-tests", "--sarif", file.to_str().expect("path")]);
        assert_eq!(code(&out), 2, "{}", common::stderr(&out));
    }
    assert!(
        fs::symlink_metadata(fifo)
            .expect("fifo")
            .file_type()
            .is_fifo()
    );
    assert!(
        fs::symlink_metadata(socket)
            .expect("socket")
            .file_type()
            .is_socket()
    );
}

#[test]
fn sarif_leaves_the_backing_file_of_a_symlinked_default_index() {
    let s = sample();
    let index = s.dir.path().join(".git/index");
    let backing = s.home.path().join("backing-index");
    fs::rename(&index, &backing).expect("backing file");
    std::os::unix::fs::symlink(&backing, &index).expect("index symlink");
    let before = fs::read(&backing).expect("index bytes");
    let out = s.run(&["lint-tests", "--sarif", backing.to_str().expect("path")]);
    assert_eq!(code(&out), 2, "{}", common::stderr(&out));
    assert_eq!(fs::read(&backing).expect("index survives"), before);
}

#[test]
fn sarif_leaves_tracked_source_inside_a_submodule() {
    let s = sample();
    let sub = s.dir.path().join("vendor");
    fs::create_dir(&sub).expect("submodule directory");
    git(&sub, &["init", "-q", "-b", "main"]);
    fs::write(sub.join("source.py"), "source = 7\n").expect("source");
    git(&sub, &["add", "source.py"]);
    git(&sub, &["commit", "-q", "-m", "source"]);
    git(s.dir.path(), &["add", "--no-warn-embedded-repo", "vendor"]);
    git(s.dir.path(), &["commit", "-q", "-m", "record gitlink"]);
    let out = s.run(&["lint-tests", "--sarif", "vendor/source.py"]);
    assert_eq!(code(&out), 2, "{}", common::stderr(&out));
    assert_eq!(
        fs::read_to_string(sub.join("source.py")).expect("source survives"),
        "source = 7\n"
    );
}
