//! The nextest runner end to end on a workspace whose test programs collide: every case keeps its
//! own identity, a second run with slow-first priorities still runs, a failure lands on the case
//! that failed, and budgets fail a slow case.

use crate::common;
use crate::common::fixture::{self, CASES};
use crate::common::{code, stdout};
use serde_json::Value;
use std::path::Path;

fn json(out: &std::process::Output) -> Value {
    serde_json::from_str(&stdout(out)).unwrap_or_else(|e| panic!("{e}: {}", stdout(out)))
}

/// Every case a run's document names as not passed, with its status, in ID order.
fn failed(doc: &Value) -> Vec<(String, String)> {
    let mut all: Vec<(String, String)> = doc["failures"]
        .as_array()
        .unwrap_or_else(|| panic!("failures: {doc}"))
        .iter()
        .map(|f| {
            (
                f["case"].as_str().unwrap_or("").to_owned(),
                f["status"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    all.sort();
    all
}

/// The case IDs the history holds for the newest run, with their statuses, read through `times`.
fn judged(dir: &std::path::Path, home: &std::path::Path) -> Vec<(String, String)> {
    let out = fixture::run(
        dir,
        home,
        &["times", "all", "--slowest", "100", "--json"],
        &[],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc = json(&out);
    let mut all: Vec<(String, String)> = doc["cases"]
        .as_array()
        .unwrap_or_else(|| panic!("cases: {doc}"))
        .iter()
        .map(|c| {
            let s = |k: &str| c[k].as_str().unwrap_or_default().to_owned();
            (s("case_id"), s("last_status"))
        })
        .collect();
    all.sort();
    all
}

#[test]
fn every_case_keeps_its_own_binary_and_a_second_run_with_priorities_passes() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    for run in ["first", "second, with priorities from the first"] {
        let out = fixture::run(&dir, home.path(), &["run", "all", "--json"], &[]);
        assert_eq!(
            code(&out),
            0,
            "{run}: {}\n{}",
            stdout(&out),
            common::stderr(&out)
        );
        let ids: Vec<String> = judged(&dir, home.path())
            .into_iter()
            .map(|(id, _)| id)
            .collect();
        let mut want: Vec<String> = CASES.iter().map(|c| (*c).to_owned()).collect();
        want.sort();
        assert_eq!(ids, want, "{run}");
        // The second run used the slow-first order, and nextest took it: no fallback.
        let all = format!("{}{}", stdout(&out), common::stderr(&out));
        assert!(!all.contains("FG6034"), "{run}: {all}");
        let doc = json(&out);
        assert_eq!(doc["cache"][0]["decision"], "unkeyable");
        assert!(
            matches!(
                doc["cache"][0]["why"].as_str(),
                Some(
                    "compiled results require declared build and test inputs"
                        | "ordinary results caching was unavailable for this run"
                )
            ),
            "{doc}"
        );
        let tool = std::path::Path::new(doc["run_dir"].as_str().expect("run_dir"))
            .join("all/nextest-tool.toml");
        let tool = std::fs::read_to_string(tool).expect("the tool config");
        assert_eq!(
            tool.contains("priority ="),
            run.starts_with("second"),
            "{run}: {tool}"
        );
    }
}

/// A folder holding a `cargo` that refuses, as nextest refuses a config, any run whose tool config
/// holds a priority, and runs the real `cargo` otherwise.
fn refusing_priorities(folder: &std::path::Path, merge: bool) -> String {
    let redirect = if merge { "" } else { " >&2" };
    let real = std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|d| d.join("cargo"))
        .find(|p| p.is_file())
        .expect("a cargo on PATH");
    let bin = folder.join("bin");
    std::fs::create_dir_all(&bin).expect("mkdir");
    let script = format!(
        "#!/bin/sh\nprev=\nfor a in \"$@\"; do\n  if [ \"$prev\" = --tool-config-file ] && grep -q '^priority' \"${{a#*:}}\"; then\n    echo \"error: for config file \\`${{a#*:}}\\` provided by tool \\`fast-gate\\`, failed to parse profile.fast-gate.overrides at index 0\"{redirect}; exit 96\n  fi\n  prev=$a\ndone\nexec '{}' \"$@\"\n",
        real.display()
    );
    let cargo = bin.join("cargo");
    std::fs::write(&cargo, script).expect("write");
    std::fs::set_permissions(&cargo, std::os::unix::fs::PermissionsExt::from_mode(0o755))
        .expect("chmod");
    let path = std::env::var("PATH").unwrap_or_default();
    format!("{}:{path}", bin.display())
}

#[test]
fn a_refused_slow_first_order_warns_and_runs_once_without_it() {
    assert_priority_retry(false);
}

#[test]
fn a_priority_refusal_on_merged_stdout_retries_the_same_way() {
    assert_priority_retry(true);
}

fn assert_priority_retry(merge: bool) {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    let tools = tempfile::tempdir().expect("temp");
    let path = refusing_priorities(tools.path(), merge);
    let first = fixture::run(
        &dir,
        home.path(),
        &["run", "all", "--json"],
        &[("PATH", &path)],
    );
    assert_eq!(code(&first), 0, "{}", stdout(&first));
    let out = fixture::run(
        &dir,
        home.path(),
        &["run", "all", "--json"],
        &[("PATH", &path)],
    );
    let doc = json(&out);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(
        doc.to_string().contains("FG6034"),
        "the fallback is said: {doc}"
    );
    assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
    let log = std::fs::read_to_string(doc["targets"][0]["log"].as_str().expect("a log"))
        .expect("the log");
    let runs = log.lines().filter(|l| l.contains("nextest-run.sh")).count();
    assert_eq!(runs, 2, "one refused run and one without the order: {log}");
    assert_eq!(doc["cases"]["passed"], CASES.len(), "{doc}");
}

#[test]
fn a_failure_in_one_of_three_programs_named_foo_lands_on_that_program() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    for (which, case) in [
        ("bin", "foo::bin/foo tests::works"),
        ("test", "foo::foo works"),
        ("lib", "foo tests::works"),
        ("x,y", "foo::odd x,y"),
    ] {
        let out = fixture::run(
            &dir,
            home.path(),
            &["run", "all", "--json"],
            &[("FIXTURE_FAIL", which)],
        );
        assert_eq!(code(&out), 1, "{which}: {}", stdout(&out));
        let doc = json(&out);
        assert_eq!(
            failed(&doc),
            [(case.to_owned(), "failed".to_owned())],
            "{which}"
        );
        // The rerun names this one case and runs it alone, though four programs have a case
        // named `works`.
        let rerun = doc["failures"][0]["rerun"]
            .as_str()
            .expect("a rerun")
            .to_owned();
        assert!(rerun.ends_with(&format!("--case '{case}'")), "{rerun}");
        let again = fixture::run(
            &dir,
            home.path(),
            &["run", "all", "--no-fail-fast", "--case", case, "--json"],
            &[("FIXTURE_FAIL", which)],
        );
        assert_eq!(code(&again), 1, "{which}: {}", stdout(&again));
        assert_eq!(json(&again)["cases"]["selected"], 1, "{which}");
    }
}

#[test]
fn a_case_over_its_budget_fails_and_one_past_its_cap_is_stopped() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    let out = fixture::run(
        &dir,
        home.path(),
        &[
            "run",
            "all",
            "--no-fail-fast",
            "--case",
            "foo tests::slow",
            "--budget",
            "300ms",
            "--json",
        ],
        &[("FIXTURE_SLOW_MS", "500")],
    );
    check_budget_result(&out, "over_budget", "FG6011");

    let out = fixture::run(
        &dir,
        home.path(),
        &[
            "run",
            "all",
            "--no-fail-fast",
            "--case",
            "foo tests::slow",
            "--budget",
            "200ms",
            "--json",
        ],
        &[("FIXTURE_SLOW_MS", "60000")],
    );
    check_budget_result(&out, "timed_out", "FG6010");
}

/// This real-process fixture inherits the host's pressure. The judge's unit tests set pressure
/// independently and cover both outcomes. Here require the right case, reason and sole error.
fn check_budget_result(out: &std::process::Output, why: &str, calm_error: &str) {
    let doc = json(out);
    let errors: Vec<_> = doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["severity"] == "error")
        .map(|d| d["code"].as_str().expect("error code"))
        .collect();
    let status = if errors == ["FG6023"] {
        assert_eq!(doc["machine"]["over_full"], true, "{doc}");
        assert_eq!(code(out), 3, "{doc}");
        "unjudged"
    } else {
        assert_eq!(errors, [calm_error], "{doc}");
        assert_eq!(code(out), 1, "{doc}");
        "failed"
    };
    assert_eq!(failed(&doc), [("foo tests::slow".into(), status.into())]);
    assert_eq!(doc["failures"][0]["why"], why, "{doc}");
}

#[test]
fn a_project_nextest_config_that_lifts_the_cap_stops_the_run_before_it_starts() {
    let s = common::Sample::new();
    let root = s.dir.path();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"m\"]\n").expect("write");
    std::fs::create_dir_all(root.join("m/.config")).expect("mkdir");
    std::fs::create_dir_all(root.join(".config")).expect("mkdir");
    std::fs::write(root.join("m/Cargo.toml"), "[package]\nname = \"m\"\n").expect("write");
    // The member's own file is one nextest never reads; the root's is the one that counts.
    std::fs::write(root.join("m/.config/nextest.toml"), "").expect("write");
    std::fs::write(
        root.join(".config/nextest.toml"),
        "[[profile.default.overrides]]\nfilter = \"all()\"\nslow-timeout = \"2min 30s\"\n",
    )
    .expect("write");
    let config = root.join("cap.toml");
    std::fs::write(
        &config,
        "[defaults]\nrust-runner = 'nextest'\n[target.m]\nrunner = \"rust\"\nmanifest = \"m/Cargo.toml\"\nbudget = \"10s\"\n",
    )
    .expect("write");
    let (doc, out) = s.json(&["run", "--config", config.to_str().expect("UTF-8")]);
    assert_eq!(code(&out), 2, "{doc}");
    let text = doc.to_string();
    assert!(
        text.contains("FG6040") && text.contains("terminate-after"),
        "{doc}"
    );
    assert_eq!(doc["targets"][0]["status"], "not_run", "{doc}");
    assert!(
        !text.contains("cargo nextest"),
        "nothing was started: {doc}"
    );
}

#[test]
fn a_filtered_failure_whose_ids_are_masked_is_never_taken_for_a_miss() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    // The secret covers the matching text of `all`'s IDs, so their masked IDs no longer hold the
    // filter's text; `peer` has no such secret and passes.
    // Under the fixture's ignored build folder, so the file is in the checkout but not tracked.
    std::fs::create_dir_all(dir.join("target")).expect("mkdir");
    let config = dir.join("target/masked-filter.toml");
    std::fs::write(
        &config,
        "[defaults]\nrust-runner = 'nextest'\n[target.all]\nrunner = \"rust\"\nmanifest = \"../Cargo.toml\"\n\
         env = { FIXTURE_TOKEN = \"foo tests::works\" }\n\n\
         [target.peer]\nrunner = \"rust\"\nmanifest = \"../Cargo.toml\"\nfilter = \"binary_id(foo)\"\n",
    )
    .expect("write");
    let out = fixture::run(
        &dir,
        home.path(),
        &[
            "run",
            "all",
            "peer",
            "--no-fail-fast",
            "--config",
            config.to_str().expect("UTF-8"),
            "--filter",
            "tests::wo",
            "--json",
        ],
        &[("FIXTURE_FAIL", "bin")],
    );
    assert_eq!(code(&out), 1, "the bin's failure stands: {}", stdout(&out));
    let doc = json(&out);
    assert_eq!(doc["targets"][0]["status"], "failed", "{doc}");
    assert_eq!(doc["targets"][1]["status"], "passed", "{doc}");
}

/// Every file under `dir` whose bytes hold `needle`.
fn holding(dir: &std::path::Path, needle: &str) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(d) = todo.pop() {
        for entry in std::fs::read_dir(&d).expect("list").flatten() {
            let p = entry.path();
            if p.is_dir() {
                todo.push(p);
            } else if std::fs::read(&p)
                .is_ok_and(|b| b.windows(needle.len()).any(|w| w == needle.as_bytes()))
            {
                found.push(p);
            }
        }
    }
    found
}

#[test]
fn a_filter_that_is_a_secret_is_kept_nowhere_in_the_home() {
    let dir = fixture::workspace();
    let home = tempfile::tempdir().expect("temp");
    let secret = "tests::wor";
    let out = fixture::run(
        &dir,
        home.path(),
        &["run", "all", "--filter", secret, "--json"],
        &[("FIXTURE_TOKEN", secret)],
    );
    let kept = holding(home.path(), secret);
    assert!(kept.is_empty(), "the secret is kept in {kept:?}");
    assert_eq!(code(&out), 0, "{}", stdout(&out));
}

#[test]
fn the_copy_of_a_project_nextest_config_is_kept_masked() {
    let s = common::Sample::new();
    let root = s.dir.path();
    std::fs::write(root.join("Cargo.toml"), "[workspace]\nmembers = [\"m\"]\n").expect("write");
    std::fs::create_dir_all(root.join("m/src")).expect("mkdir");
    std::fs::create_dir_all(root.join(".config")).expect("mkdir");
    std::fs::write(
        root.join("m/Cargo.toml"),
        "[package]\nname = \"m\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .expect("write");
    fixture::lock(root, "m");
    std::fs::write(root.join("m/src/lib.rs"), "#[test]\nfn t() {}\n").expect("write");
    std::fs::write(
        root.join(".config/nextest.toml"),
        "# the deploy key is hush-hush-value\n[profile.default]\nfail-fast = false\n",
    )
    .expect("write");
    let config = root.join("masked.toml");
    std::fs::write(
        &config,
        "[defaults]\nrust-runner = 'nextest'\n[target.m]\nrunner = \"rust\"\nmanifest = \"m/Cargo.toml\"\n",
    )
    .expect("write");
    let home = tempfile::tempdir().expect("temp");
    let out = fixture::run(
        root,
        home.path(),
        &["run", "--config", config.to_str().expect("UTF-8"), "--json"],
        &[("DEPLOY_TOKEN", "hush-hush-value")],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap_or(Value::Null);
    assert_eq!(code(&out), 0, "{doc}");
    let folder = Path::new(doc["run_dir"].as_str().expect("a run folder")).join("m");
    for e in std::fs::read_dir(&folder).expect("list").flatten() {
        let text = String::from_utf8_lossy(&std::fs::read(e.path()).expect("read")).into_owned();
        assert!(
            !text.contains("hush-hush"),
            "{}: {text}",
            e.path().display()
        );
    }
}

#[test]
fn a_binarys_cases_keep_running_once_their_times_set_the_order() {
    // One binary, so every case's ID holds a `/`, and a name with punctuation: the order the
    // first run's times give must be one nextest takes.
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    std::fs::create_dir_all(root.join("src")).expect("mkdir");
    std::fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"p\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    )
    .expect("write");
    fixture::lock(root, "p");
    std::fs::write(
        root.join("src/main.rs"),
        "fn main() {}\n\n#[cfg(test)]\nmod t {\n    #[test]\n    fn works() {}\n    #[test]\n    fn v1_2() {}\n}\n",
    )
    .expect("write");
    std::fs::write(
        root.join("fast-gate.toml"),
        "[defaults]\nrust-runner = 'nextest'\n[target.p]\nrunner = \"rust\"\nmanifest = \"Cargo.toml\"\n",
    )
    .expect("write");
    std::fs::write(root.join(".gitignore"), "/target\n/.git-fixture-home\n").expect("write");
    common::git(root, &["init", "-q", "-b", "main"]);
    common::git(root, &["add", "-A"]);
    common::git(root, &["commit", "-q", "-m", "p"]);
    let home = tempfile::tempdir().expect("temp");
    for run in ["first", "second, ordered by the first's times"] {
        let out = fixture::run(root, home.path(), &["run", "p", "--json"], &[]);
        let all = format!("{}{}", stdout(&out), common::stderr(&out));
        assert_eq!(code(&out), 0, "{run}: {all}");
        assert!(!all.contains("FG6034"), "{run}: the order was taken: {all}");
    }
}
