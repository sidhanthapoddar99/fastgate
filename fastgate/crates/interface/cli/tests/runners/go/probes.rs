//! A Go target's key asks Go for its release, its settings and its list of packages before the run,
//! and again after it, before a pass is stored. The list is the slow one. It is kept while no file
//! of the checkout moved and the release and the settings say the same.

use super::{project, run};
use crate::common::target;
use serde_json::Value;
use std::fs;

const PASSES: &str = "package fixture\nimport \"testing\"\nfunc TestGood(t *testing.T) {}\n";
const WIDE_TEST: &str = r#"package fixture
import ("os/exec"; "strings"; "testing")
func TestGood(t *testing.T) {
    said, err := exec.Command("cat", "data.txt").Output()
    if err != nil || strings.TrimSpace(string(said)) != "good" {
        t.Fatal(string(said), err)
    }
}
"#;

/// How many questions the worker asked its tools before `go test` started, and after it ended,
/// optionally scoped to one target name in a multi-target run.
fn asked_for(doc: &Value, target_name: Option<&str>) -> (usize, usize) {
    let stages = doc["stages"].as_array().expect("stages");
    let matches_target =
        |stage: &Value| target_name.is_none_or(|name| stage["target"].as_str() == Some(name));
    let span = |stage: &Value| {
        let at = |name: &str| stage[name].as_f64().expect("a time");
        (at("start_ms"), at("end_ms"))
    };
    let test = stages
        .iter()
        .find(|stage| stage["name"] == "go_test" && matches_target(stage));
    let (start, end) = span(test.expect("go test ran"));
    let probes = stages.iter().filter(|stage| {
        stage["name"] == "cache_tool_probe" && stage["process"] == "worker" && matches_target(stage)
    });
    let times: Vec<_> = probes.map(span).collect();
    let before = times.iter().filter(|(_, ended)| *ended <= start).count();
    let after = times.iter().filter(|(began, _)| *began >= end).count();
    (before, after)
}

fn asked(doc: &Value) -> (usize, usize) {
    asked_for(doc, None)
}

fn count_stage(doc: &Value, name: &str) -> usize {
    doc["stages"]
        .as_array()
        .expect("stages")
        .iter()
        .filter(|stage| stage["name"] == name)
        .count()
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
        assert_eq!(
            count_stage(&doc, "test_list"),
            0,
            "runner should reuse the keyer's bounded go list answer: {}",
            doc["stages"]
        );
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
fn coordinator_shares_go_list_with_workers_in_a_multi_target_run() {
    use super::seed;
    use crate::common::{Sample, code, fixture, git, stdout, write};

    let home = tempfile::tempdir().expect("Go cache home on disk");
    let sample = Sample::with_home(home);
    let dir = sample.dir.path();
    let config = "
[boundary.a]
paths = ['a/**', 'go.mod']
[boundary.b]
paths = ['b/**', 'go.mod']
[target.go_a]
boundary = 'a'
runner = 'go'
packages = ['./a']
threads = 1
[target.go_a.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
[target.go_b]
boundary = 'b'
runner = 'go'
packages = ['./b']
threads = 1
[target.go_b.env]
GOENV = 'off'
GOFLAGS = ''
GOTOOLCHAIN = 'local'
";
    crate::common::write_project(dir.join("fastgate.toml"), config).expect("config");
    write(dir, "go.mod", "module example.test/multi\n\ngo 1.24\n");
    write(
        dir,
        "a/a_test.go",
        "package a\nimport \"testing\"\nfunc TestA(t *testing.T) {}\n",
    );
    write(
        dir,
        "b/b_test.go",
        "package b\nimport \"testing\"\nfunc TestB(t *testing.T) {}\n",
    );
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "two go targets"]);

    let tools = tempfile::tempdir().unwrap();
    let events_file = tools.path().join("go.events");
    let path = fixture::shim(
        tools.path(),
        "go",
        &format!(
            "if [ \"$1\" = list ] || [ \"$1\" = test ]; then echo \"$*\" >> '{}'; fi",
            events_file.display()
        ),
    );
    let (mut fastgate, _runtime) = fixture::command(dir, &sample.home.path().join("fastgate"));
    fastgate
        .env_remove("GOCACHE")
        .env_remove("GOCACHEPROG")
        .env_remove("GOFLAGS")
        .env("PATH", &path);
    if let Some(cache) = seed::suite_cache() {
        fastgate.env("GOCACHE", cache);
    }
    let out = fastgate
        .args(["run", "go_a", "go_b", "--json", "--why"])
        .output()
        .expect("run fastgate");
    let doc: Value = serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|error| panic!("{error}: {}", stdout(&out)));
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(count_stage(&doc, "test_list"), 0, "{}", doc["stages"]);

    for name in ["go_a", "go_b"] {
        assert!(
            target(&doc, name)["cache"]["why"]
                .to_string()
                .contains("a verified pass was stored"),
            "{doc}"
        );
        // Each worker reuses the coordinator's shared `go list` before `go_test` (so it only
        // probes `go version` + `go env`), and never carries that shared answer across `go_test`
        // (so after `go_test` it probes `go version` + `go env` + fresh `go list`: before + 1).
        let (before, after) = asked_for(&doc, Some(name));
        assert!(before >= 2, "{name}: {doc}");
        assert_eq!(
            after,
            before + 1,
            "{name} must skip pre-run go list via coordinator handoff and run fresh after go_test: {}",
            doc["stages"]
        );
    }

    let events: Vec<_> = fs::read_to_string(&events_file)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    for pkg in ["./a", "./b"] {
        let pkg_events: Vec<_> = events
            .iter()
            .filter(|line| line.split_whitespace().any(|tok| tok == pkg))
            .collect();
        let test_pos = pkg_events
            .iter()
            .position(|line| line.starts_with("test "))
            .unwrap_or_else(|| panic!("expected go test for {pkg}: {pkg_events:?}"));
        assert!(
            pkg_events[..test_pos]
                .iter()
                .any(|line| line.starts_with("list ")),
            "expected pre-test go list for {pkg}: {pkg_events:?}"
        );
        assert!(
            pkg_events[test_pos + 1..]
                .iter()
                .any(|line| line.starts_with("list ")),
            "expected fresh post-test go list for {pkg}: {pkg_events:?}"
        );
    }
}

#[test]
fn a_file_edited_during_go_list_refuses_stale_handoff_and_reruns_wide_test() {
    use super::run_with_cache;
    use crate::common::{fixture, write};

    let sample = project(WIDE_TEST);
    let dir = sample.dir.path();
    write(dir, "data.txt", "good\n");
    let gocache = sample.home.path().join("private-gocache");
    fs::create_dir_all(&gocache).unwrap();

    // Prime Go's own test cache with a passing run of WIDE_TEST while data.txt == "good".
    let (doc, exit) = run_with_cache(&sample, dir, &[], &[], Some(&gocache));
    assert_eq!(exit, 0, "{doc}");

    // Break external fixture data, then switch fixture_test.go to non-wide PASSES.
    write(dir, "data.txt", "bad\n");
    fs::write(dir.join("fixture_test.go"), PASSES).unwrap();

    // Call 1 of `go list` is the starter's reuse lookup; call 2 is the worker's pre-run key probe.
    // During call 2, capture the non-wide JSON, then overwrite fixture_test.go back to WIDE_TEST
    // (whose pass is still cached in `gocache`) before returning the stale JSON.
    let tools = tempfile::tempdir().unwrap();
    let wide_copy = tools.path().join("wide.go");
    let calls = tools.path().join("list.calls");
    let once = tools.path().join("swapped");
    let saved = tools.path().join("saved.json");
    fs::write(&wide_copy, WIDE_TEST).unwrap();
    let path = fixture::shim(
        tools.path(),
        "go",
        &format!(
            "if [ \"$1\" = list ]; then\n\
               echo hit >> '{calls}'\n\
               count=$(wc -l < '{calls}' | tr -d ' ')\n\
               if [ \"$count\" = 2 ] && [ ! -f '{once}' ]; then\n\
                 touch '{once}'\n\
                 \"$real\" \"$@\" > '{saved}'\n\
                 cp '{wide}' '{target}'\n\
                 cat '{saved}'\n\
                 exit 0\n\
               fi\n\
             fi",
            calls = calls.display(),
            once = once.display(),
            saved = saved.display(),
            wide = wide_copy.display(),
            target = dir.join("fixture_test.go").display(),
        ),
    );
    let (doc, exit) = run_with_cache(&sample, dir, &[], &[("PATH", &path)], Some(&gocache));
    assert!(once.exists(), "mid-list edit hook must have fired");
    assert!(
        count_stage(&doc, "test_list") >= 1,
        "mid-list edit must refuse proof certification so GoRunner runs a fresh test_list: {}",
        doc["stages"]
    );
    assert_eq!(
        exit, 1,
        "mid-list edit must refuse stale non-wide proof and rerun wide test fresh: {doc}"
    );
    assert!(
        doc["failure_output"].to_string().contains("bad"),
        "expected TestGood failure reading bad data.txt, got: {}",
        doc["failure_output"]
    );
}

#[test]
fn a_file_edited_between_local_key_probe_and_runner_refuses_cached_initial() {
    use super::run_with_cache;
    use crate::common::write;
    use std::os::unix::fs::PermissionsExt;

    let sample = project(WIDE_TEST);
    let dir = sample.dir.path();
    write(dir, "data.txt", "good\n");
    let gocache = sample.home.path().join("private-gocache");
    fs::create_dir_all(&gocache).unwrap();

    // Prime Go's own test cache with a passing run of WIDE_TEST under CGO_ENABLED=1.
    let (doc, exit) = run_with_cache(&sample, dir, &[], &[("CGO_ENABLED", "1")], Some(&gocache));
    assert_eq!(exit, 0, "{doc}");

    // Break external data and switch to non-wide PASSES.
    write(dir, "data.txt", "bad\n");
    fs::write(dir.join("fixture_test.go"), PASSES).unwrap();

    // `pass::inputs` runs `go list` to completion first, then probes `$CC --version`.
    // Call 1 is the starter's lookup; call 2 is the worker's lookup right before `GoRunner`
    // starts. Swapping `fixture_test.go` back to WIDE_TEST on call 2 tests the exact window
    // between local key probing and `GoRunner::cached_initial`.
    let tools = tempfile::tempdir().unwrap();
    let wide_copy = tools.path().join("wide.go");
    let calls_file = tools.path().join("cc.calls");
    let swapped = tools.path().join("swapped");
    fs::write(&wide_copy, WIDE_TEST).unwrap();
    let real_cc = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .flat_map(|dir| [dir.join("gcc"), dir.join("cc"), dir.join("clang")])
        .find(|path| path.is_file())
        .expect("a C compiler on PATH");
    let cc_bin = tools.path().join("fake-cc");
    let cc_script = format!(
        "#!/bin/sh\n\
         if [ \"$1\" = --version ]; then\n\
           echo hit >> '{calls}'\n\
           count=$(wc -l < '{calls}' | tr -d ' ')\n\
           if [ \"$count\" = 2 ] && [ ! -f '{swapped}' ]; then\n\
             touch '{swapped}'\n\
             cp '{wide}' '{target}'\n\
           fi\n\
         fi\n\
         exec '{real_cc}' \"$@\"\n",
        calls = calls_file.display(),
        swapped = swapped.display(),
        wide = wide_copy.display(),
        target = dir.join("fixture_test.go").display(),
        real_cc = real_cc.display(),
    );
    fs::write(&cc_bin, cc_script).unwrap();
    fs::set_permissions(&cc_bin, fs::Permissions::from_mode(0o755)).unwrap();

    let cc_str = cc_bin.to_string_lossy().into_owned();
    let (doc, exit) = run_with_cache(
        &sample,
        dir,
        &[],
        &[("CGO_ENABLED", "1"), ("CC", &cc_str)],
        Some(&gocache),
    );
    assert!(
        swapped.exists(),
        "CC hook must fire inside worker between go list and GoRunner: {doc}"
    );
    assert!(
        count_stage(&doc, "test_list") >= 1,
        "GoRunner must refuse stale local go list and run a fresh test_list: {}",
        doc["stages"]
    );
    assert_eq!(
        exit, 1,
        "edited file between local key probe and runner must withdraw Go cache and fail: {doc}"
    );
    assert!(
        doc["failure_output"].to_string().contains("bad"),
        "expected TestGood failure reading bad data.txt, got: {}",
        doc["failure_output"]
    );
}
