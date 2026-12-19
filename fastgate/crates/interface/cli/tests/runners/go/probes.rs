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
        let test_lists = doc["stages"]
            .as_array()
            .expect("stages")
            .iter()
            .filter(|stage| stage["name"] == "test_list")
            .count();
        assert_eq!(
            test_lists, 0,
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
    let list_calls = tools.path().join("list.calls");
    let path = fixture::shim(
        tools.path(),
        "go",
        &format!(
            "if [ \"$1\" = list ]; then echo \"$*\" >> '{}'; fi",
            list_calls.display()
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
    for name in ["go_a", "go_b"] {
        assert!(
            target(&doc, name)["cache"]["why"]
                .to_string()
                .contains("a verified pass was stored"),
            "{doc}"
        );
    }
    let test_lists = doc["stages"]
        .as_array()
        .expect("stages")
        .iter()
        .filter(|stage| stage["name"] == "test_list")
        .count();
    assert_eq!(test_lists, 0, "{}", doc["stages"]);
    // Starter + coordinator look up each target once before dispatch, workers reuse the
    // coordinator's shared go list before running, and each worker asks fresh once after.
    let calls: Vec<_> = fs::read_to_string(&list_calls)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    // Without sharing, 2 targets x (starter + coordinator + worker-before + worker-after) = 8;
    // with coordinator->worker sharing, workers skip worker-before -> at most 6.
    assert!(
        calls.len() <= 6,
        "expected shared go list handoff: {calls:?}"
    );
}
