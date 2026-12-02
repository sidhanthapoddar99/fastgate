//! Declared cache receipts survive a checkout change and reject a changed input.

use crate::common::{Sample, code, git, stdout};
use serde_json::Value;
use std::{fs, path::Path};

const TARGETS: &str = r#"
[project]
id = "native-cache"
[target.app-tests]
runner = "command"
command = ["true"]
owns = ["app/**"]
[target.peer-tests]
runner = "command"
command = ["true"]
owns = ["peer/**"]
"#;

const RUFF: &str = r#"
printf '%s
' "$*" >> ../.git/ruff.calls
if [ "$1" = "--version" ]; then echo 'ruff 0.17.6'; exit 0; fi
case "$*" in *--show-files*) echo a.py; exit 0 ;; esac
printf '[2026-11-29][00:00:00][ruff::diagnostics][DEBUG] Checking: a.py
' >&2
printf '[2026-11-29][00:00:00][ruff::commands::check][DEBUG] Checked 1 files in: 1ms
' >&2
if grep -q broken a.py || [ -e "../.git/force-ruff-fail-${PWD##*/}" ]; then
  echo '[{"code":"F401","filename":"a.py","location":{"row":1,"column":1},"message":"bad","fix":null}]'
  exit 1
fi
echo '[]'
"#;

fn fixture() -> (Sample, tempfile::TempDir) {
    let sample = Sample::new();
    let root = sample.dir.path();
    let mut config = TARGETS.to_owned();
    for unit in ["app", "peer"] {
        write_unit(root, unit, &mut config);
    }
    fs::write(root.join("fast-gate.toml"), config).unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "native units"]);
    fs::write(root.join("whole-tree"), "an unowned path").unwrap();
    git(root, &["add", "whole-tree"]);
    git(root, &["commit", "-qm", "select the full native units"]);
    let clone = tempfile::tempdir().unwrap();
    git(root, &["clone", "-q", ".", clone.path().to_str().unwrap()]);
    fs::copy(
        root.join(".git/info/exclude"),
        clone.path().join(".git/info/exclude"),
    )
    .unwrap();
    (sample, clone)
}

fn write_unit(root: &Path, unit: &str, config: &mut String) {
    use std::fmt::Write;
    let body = super::typecheck::TSC
        .replace("b.ts", "a.ts")
        .replace(r#""$PWD/a.ts" "$PWD/a.ts""#, r#""$PWD/a.ts""#);
    let dir = root.join(unit);
    fs::create_dir(&dir).unwrap();
    for (name, data) in [
        ("ruff", RUFF),
        ("tsc", &body),
        ("a.py", "value = 1\n"),
        ("a.ts", "export const value = 1;\n"),
        ("ruff.toml", ""),
        (".gitignore", "# fixture ignore\n"),
        ("tsconfig.json", "{}"),
    ] {
        fs::write(dir.join(name), data).unwrap();
    }
    for (kind, tool, version, extra) in [
        ("lint", "ruff", "0.17.6", "paths = [\"a.py\"]"),
        (
            "typecheck",
            "tsc",
            "7.0.2",
            "project-file = \"tsconfig.json\"",
        ),
    ] {
        writeln!(
            config,
            r#"
[target.{unit}-{kind}]
rung = "{kind}"
runner = "{tool}"
root = "{unit}"
version = "{version}"
executable = "./{tool}"
launcher = ["sh"]
follows = ["{unit}-tests"]
cache-inputs = "declared"
{extra}
"#
        )
        .unwrap();
    }
}

fn run(sample: &Sample, root: &Path, kind: &str, rate: &str, expected: i32) -> Value {
    let output = sample
        .command()
        .current_dir(root)
        .args([kind, "--changed", "HEAD^", "--json"])
        .env("FASTGATE_CACHE_SAMPLE_BPS", rate)
        .output()
        .unwrap();
    assert_eq!(code(&output), expected, "{}", stdout(&output));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn decisions(doc: &Value, app: &str, peer: &str) {
    let notes = doc["cache"].as_array().unwrap();
    for (name, decision) in [("app-", app), ("peer-", peer)] {
        let entry = notes
            .iter()
            .find(|note| note["target"].as_str().unwrap().starts_with(name));
        assert_eq!(entry.unwrap()["decision"], decision, "{doc}");
    }
}

#[test]
fn clean_passes_cross_clones_and_a_lint_or_type_error_only_invalidates_its_unit() {
    let (sample, clone) = fixture();
    for kind in ["lint", "typecheck"] {
        decisions(
            &run(&sample, sample.dir.path(), kind, "0", 0),
            "miss",
            "miss",
        );
        decisions(&run(&sample, clone.path(), kind, "0", 0), "hit", "hit");
    }

    let clone = clone.path();
    assert!(!clone.join(".git/ruff.calls").exists());
    assert!(!clone.join(".git/web.calls").exists());
    fs::write(clone.join("app/a.py"), "broken\n").unwrap();
    fs::write(clone.join("app/a.ts"), "broken\n").unwrap();
    for kind in ["lint", "typecheck"] {
        let doc = run(&sample, clone, kind, "0", 1);
        decisions(&doc, "miss", "hit");
        assert_eq!(doc["summary"]["failed"], 1, "{doc}");
        assert_eq!(
            doc["units"][0]["findings"].as_array().unwrap().len(),
            1,
            "{doc}"
        );
    }
}

#[test]
fn config_ignore_and_tool_changes_force_a_fresh_verdict() {
    let (sample, clone) = fixture();
    let root = sample.dir.path();
    decisions(&run(&sample, root, "lint", "0", 0), "miss", "miss");
    let clone = clone.path();
    for (relative, text, expected) in [
        ("app/ruff.toml", "line-length = 100\n", 0),
        ("app/.gitignore", "# a different ignore\n", 0),
        ("app/ruff", "echo 'ruff 9.9.9'\n", 3),
    ] {
        fs::write(clone.join(relative), text).unwrap();
        decisions(&run(&sample, clone, "lint", "0", expected), "miss", "hit");
    }
}

#[test]
fn a_declared_hit_can_be_forced_to_sample() {
    let (sample, clone) = fixture();
    run(&sample, sample.dir.path(), "lint", "0", 0);
    let doc = run(&sample, clone.path(), "lint", "10000", 0);
    decisions(&doc, "miss", "miss");
    for note in doc["cache"].as_array().unwrap() {
        assert!(
            note["why"]
                .as_str()
                .unwrap()
                .contains("sampled declared pass"),
            "{doc}"
        );
    }
    assert!(clone.path().join(".git/ruff.calls").exists());
}

#[test]
fn a_sampled_disagreement_disables_only_its_units_cache() {
    let (sample, clone) = fixture();
    run(&sample, sample.dir.path(), "lint", "0", 0);
    let marker = clone.path().join(".git/force-ruff-fail-app");
    fs::write(&marker, "").unwrap();
    decisions(
        &run(&sample, clone.path(), "lint", "10000", 1),
        "miss",
        "miss",
    );
    fs::remove_file(&marker).unwrap();
    decisions(
        &run(&sample, clone.path(), "lint", "0", 0),
        "unkeyable",
        "hit",
    );
}

#[test]
fn a_slow_warm_lookup_is_bypassed_without_skipping_the_checker() {
    let (sample, clone) = fixture();
    run(&sample, sample.dir.path(), "lint", "0", 0);
    let path = fast_gate_home::Area::Store.path(&sample.home.path().join("fastgate"));
    let mut history =
        fast_gate_home::Store::open_at(&path, fast_gate_home::store::MIGRATIONS).unwrap();
    fast_gate_timings::record_native_lookups(
        &mut history,
        "native-cache",
        clone.path().to_str().unwrap(),
        [("app-lint", Some(100_000)), ("app-lint", Some(90_000))],
    )
    .unwrap();
    let doc = run(&sample, clone.path(), "lint", "0", 0);
    decisions(&doc, "bypassed", "hit");
    assert!(clone.path().join(".git/ruff.calls").exists());
    assert!(doc["cache"].as_array().unwrap().iter().any(|note| {
        note["why"]
            .as_str()
            .unwrap()
            .contains("warm cache lookup took 90000 ms")
    }));
}
