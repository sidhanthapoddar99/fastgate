//! A Go target's key asks Go for its release, its settings and its list of packages before the run,
//! and again after it, before a pass is stored. The list is the slow one. It is kept while no file
//! of the checkout moved and the release and the settings say the same.

use super::{project, run};
use crate::common::target;
use serde_json::Value;
use std::fs;

const PASSES: &str = "package fixture\nimport \"testing\"\nfunc TestGood(t *testing.T) {}\n";

/// How many questions the worker asked its tools before `go test` started, and after it ended.
fn asked(doc: &Value) -> (usize, usize) {
    let stages = doc["stages"].as_array().expect("stages");
    let span = |stage: &Value| {
        let at = |name: &str| stage[name].as_f64().expect("a time");
        (at("start_ms"), at("end_ms"))
    };
    let test = stages.iter().find(|stage| stage["name"] == "go_test");
    let (start, end) = span(test.expect("go test ran"));
    let probes = stages
        .iter()
        .filter(|stage| stage["name"] == "cache_tool_probe" && stage["process"] == "worker");
    let times: Vec<_> = probes.map(span).collect();
    let before = times.iter().filter(|(_, ended)| *ended <= start).count();
    let after = times.iter().filter(|(began, _)| *began >= end).count();
    (before, after)
}

fn why(doc: &Value) -> String {
    target(doc, "go")["cache"]["why"].to_string()
}

#[test]
fn the_list_from_before_the_run_keys_the_pass_it_stores() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    for test in [PASSES, &PASSES.replace("Good", "Better")] {
        fs::write(dir.join("fixture_test.go"), test).expect("test");
        let (doc, exit) = run(&sample, dir, &[], &[]);
        assert_eq!(exit, 0, "{doc}");
        let (before, after) = asked(&doc);
        assert!(before >= 3, "{doc}");
        assert_eq!(after, before - 1, "{}", doc["stages"]);
        assert!(why(&doc).contains("a verified pass was stored"), "{doc}");
    }
}

#[test]
fn a_file_written_during_the_run_asks_for_the_list_again_and_stores_no_pass() {
    let writes = "package fixture\nimport (\"os\"; \"testing\")\n\
                  func TestWrites(t *testing.T) { os.WriteFile(\"made.txt\", nil, 0o600) }\n";
    let sample = project(writes);
    let dir = sample.dir.path();
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    let (before, after) = asked(&doc);
    assert!(before >= 3, "{doc}");
    assert_eq!(after, before, "{}", doc["stages"]);
    assert!(!why(&doc).contains("stored"), "{doc}");
}

#[test]
fn workspace_mode_asks_go_list_afresh_after_run() {
    let sample = project(PASSES);
    let dir = sample.dir.path();
    let sibling = tempfile::tempdir().expect("sibling workspace module");
    fs::write(
        sibling.path().join("go.mod"),
        "module example.test/tools\n\ngo 1.24\n",
    )
    .expect("sibling go.mod");
    let work = format!("go 1.24\n\nuse (\n\t.\n\t{}\n)\n", sibling.path().display());
    fs::write(dir.join("go.work"), work).expect("go.work");
    crate::common::git(dir, &["add", "go.work"]);
    crate::common::git(dir, &["commit", "-qm", "add tracked go.work"]);
    let (doc, exit) = run(&sample, dir, &[], &[]);
    assert_eq!(exit, 0, "{doc}");
    let (before, after) = asked(&doc);
    assert!(before >= 3, "{doc}");
    assert_eq!(
        after, before,
        "workspace mode must ask go list afresh after the run: {}",
        doc["stages"]
    );
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");
}

#[cfg(unix)]
#[test]
fn warm_hit_rejects_stale_pass_when_goenv_changes_during_listing() {
    use std::os::unix::fs::PermissionsExt;

    let sample = project(PASSES);
    let dir = sample.dir.path();
    // Add a build-tagged test that fails when GOFLAGS enables `-tags=failtag`.
    fs::write(
        dir.join("tagged_test.go"),
        "//go:build failtag\n\npackage fixture\nimport \"testing\"\nfunc TestTaggedFails(t *testing.T) { t.Fatal(\"failtag enabled\") }\n",
    )
    .expect("tagged test");
    let goenv_dir = tempfile::tempdir().expect("goenv dir");
    let goenv = goenv_dir.path().join("go.env");
    fs::write(&goenv, "GOFLAGS=\n").expect("initial goenv");
    // Point the target at the external GOENV file instead of GOENV=off, without overriding GOFLAGS.
    let cfg = format!(
        "[target.go]\nrunner = 'go'\nthreads = 2\n[target.go.env]\nGOENV = '{}'\nGOTOOLCHAIN = 'local'\n",
        goenv.display()
    );
    crate::common::write_project(dir.join("fastgate.toml"), &cfg).expect("config");
    crate::common::git(
        dir,
        &["add", "fastgate.toml", ".fastgate", "tagged_test.go"],
    );
    crate::common::git(dir, &["commit", "-qm", "goenv and tagged test"]);

    // Wrap `go` identically for both runs so run 2 matches run 1's executable key; arming the
    // trigger before run 2 makes the first `go list` flip GOENV to `-tags=failtag` after Go reads
    // the old settings and before `go list` returns.
    let bin_dir = tempfile::tempdir().expect("bin dir");
    let arm = bin_dir.path().join("arm");
    let env_done = bin_dir.path().join("env_done");
    let real_go = std::process::Command::new("sh")
        .args(["-c", "command -v go"])
        .output()
        .expect("locate go");
    assert!(real_go.status.success());
    let real_go = String::from_utf8(real_go.stdout)
        .expect("utf8")
        .trim()
        .to_owned();
    let wrapper = bin_dir.path().join("go");
    let script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = \"env\" ] && [ -f \"{arm}\" ]; then\n\
           \"{real_go}\" \"$@\"\n\
           status=$?\n\
           : > \"{env_done}\"\n\
           exit $status\n\
         fi\n\
         if [ \"$1\" = \"list\" ] && [ -f \"{arm}\" ]; then\n\
           \"{real_go}\" \"$@\"\n\
           status=$?\n\
           i=0\n\
           while [ ! -f \"{env_done}\" ] && [ $i -lt 50 ]; do\n\
             sleep 0.01\n\
             i=$((i + 1))\n\
           done\n\
           rm -f \"{arm}\" \"{env_done}\"\n\
           printf 'GOFLAGS=-tags=failtag\\n' > \"{goenv}\"\n\
           exit $status\n\
         fi\n\
         exec \"{real_go}\" \"$@\"\n",
        arm = arm.display(),
        env_done = env_done.display(),
        real_go = real_go,
        goenv = goenv.display(),
    );
    fs::write(&wrapper, script).expect("write go wrapper");
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755)).expect("chmod");

    let path = format!(
        "{}:{}",
        bin_dir.path().display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let run_kept = |dir: &std::path::Path, path: &str| -> (Value, i32) {
        let mut command = sample.kept_command();
        for name in ["GOCACHE", "GOCACHEPROG", "GOFLAGS"] {
            command.env_remove(name);
        }
        if let Some(cache) = super::seed::suite_cache() {
            command.env("GOCACHE", cache);
        }
        let out = command
            .env("PATH", path)
            .current_dir(dir)
            .args(["run", "go", "--json", "--why"])
            .output()
            .expect("run fastgate");
        crate::common::document(&out)
    };

    // First run primes a warm verified pass under GOFLAGS="".
    let (doc, exit) = run_kept(dir, &path);
    assert_eq!(exit, 0, "prime run should pass: {doc}");
    assert!(why(&doc).contains("a verified pass was stored"), "{doc}");

    // Confirm an un-armed second run genuinely reuses the warm pass.
    let (doc, exit) = run_kept(dir, &path);
    assert_eq!(exit, 0, "un-armed run should pass: {doc}");
    assert!(
        !target(&doc, "go")["reused"].is_null(),
        "un-armed run should hit the warm pass: {doc}"
    );

    // Arm the wrapper so the next run's `go list` mutates GOENV before returning.
    fs::write(&arm, "").expect("arm trigger");
    let (doc, exit) = run_kept(dir, &path);
    assert_ne!(
        exit, 0,
        "warm hit must be rejected and the failing build-tagged test must run: {doc}"
    );
    assert!(
        target(&doc, "go")["reused"].is_null(),
        "must not reuse the stale pass: {doc}"
    );
}
