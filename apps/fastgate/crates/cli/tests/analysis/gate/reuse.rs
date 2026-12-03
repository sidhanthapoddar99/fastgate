//! Two independent native projects that can share a gate without sharing a tool verdict.

mod review;

use super::{gate, git, guard_off};
use crate::common::Sample;
use serde_json::Value;
use std::{fmt::Write, fs, path::Path};

const RUN: &[&str] = &["--all"];

fn fixture(configure: impl FnOnce(&Path, &mut String)) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    let mut config = String::from("[share]\nmemory = '1GiB'\ncpu = '2'\n");
    for name in ["app", "peer"] {
        write_unit(root, name, &mut config);
    }
    super::super::native_cache::probe_controls(&sample, root);
    configure(root, &mut config);
    fs::write(root.join("fastgate.toml"), config).unwrap();
    git(root, &["add", "-A"]);
    git(
        root,
        &["commit", "-qm", "configure the two native projects"],
    );
    sample
}

fn write_unit(root: &Path, name: &str, config: &mut String) {
    let dir = root.join(name);
    fs::create_dir(&dir).unwrap();
    let oxlint = include_str!("../../../../lint/tests/fakes/oxlint.sh");
    let oxfmt = include_str!("../../../../lint/tests/fakes/oxfmt.sh");
    for (file, data) in [
        ("oxlint", recorded_ox(oxlint, "oxlint")),
        ("oxfmt", recorded_ox(oxfmt, "oxfmt")),
        ("tsc", super::super::native_cache::recorded_tsc()),
        ("a.ts", "export const value = 1;\n".to_owned()),
        ("tsconfig.json", "{}".to_owned()),
        (
            ".gitignore",
            "/generated/\n*.config.mts\n/theme.css\n/config/policy.json\n".to_owned(),
        ),
    ] {
        fs::write(dir.join(file), data).unwrap();
    }
    write_targets(config, name);
}

fn recorded_ox(script: &str, tool: &str) -> String {
    const LOG_CALL: &str = r#"printf 'argv: %s\n' "$*" >> calls.log"#;
    let (before, after) = script
        .split_once(LOG_CALL)
        .expect("the fake tool logs each call");
    format!(
        "{before}fixture_recorded=1\ntop=${{PWD%/*}}\nmktemp \"${{FASTGATE_HOME%/*}}/fixture-calls/${{top##*/}}/{tool}.XXXXXX\" >/dev/null || exit 2\n{after}"
    )
}

fn write_targets(config: &mut String, name: &str) {
    for (suffix, runner, rung, version, inputs) in [
        ("lint", "oxlint", "lint", "1.95.0", "paths = ['*.ts']"),
        ("format", "oxfmt", "format", "0.80.0", "paths = ['*.ts']"),
        (
            "types",
            "tsc",
            "typecheck",
            "7.0.2",
            "project-file = 'tsconfig.json'",
        ),
    ] {
        writeln!(
            config,
            r#"
[target.{name}-{suffix}]
runner = "{runner}"
rung = "{rung}"
root = "{name}"
version = "{version}"
launcher = ["sh"]
executable = "./{runner}"
cache-inputs = "declared"
follows = ["{name}-tests"]
{inputs}
"#
        )
        .unwrap();
    }
    writeln!(
        config,
        r#"
[target.{name}-tests]
runner = "command"
command = ["true"]
cache-inputs = "declared"
owns = ["{name}/**"]
"#
    )
    .unwrap();
}

fn assert_decisions(doc: &Value, app: &str, peer: &str) {
    for (rung, suffixes) in [(0, &["lint", "format"][..]), (1, &["types"][..])] {
        let notes = doc["rungs"][rung]["details"]["cache"].as_array().unwrap();
        for (name, expected) in [("app", app), ("peer", peer)] {
            for suffix in suffixes {
                let target = format!("{name}-{suffix}");
                assert!(
                    notes
                        .iter()
                        .any(|note| note["target"] == target && note["decision"] == expected),
                    "expected {expected} for {target}: {notes:?}"
                );
            }
        }
    }
}

#[test]
#[ignore = "the current gate has no Oxlint or Oxfmt results cache"]
fn cached_native_units_keep_coverage_and_an_edit_misses_only_its_units() {
    if guard_off() {
        return;
    }
    let sample = fixture(|_, _| {});
    gate(&sample, RUN, 0);
    gate(&sample, RUN, 0);
    let repeat = gate(&sample, RUN, 0);
    assert_decisions(&repeat, "hit", "hit");
    fs::write(
        sample.dir.path().join("app/a.ts"),
        "export const value = 3;\n",
    )
    .unwrap();
    let edited = gate(&sample, RUN, 0);
    assert_decisions(&edited, "miss", "hit");
}

#[test]
fn a_cached_typecheck_cannot_credit_an_unchecked_declared_input() {
    if guard_off() {
        return;
    }
    let sample = fixture(|_, _| {});
    gate(&sample, RUN, 0);
    let (warm, output) = sample.json_env(
        &["typecheck", "--changed", "HEAD~1", "app-types"],
        &[("FASTGATE_CACHE_SAMPLE_BPS", "0")],
    );
    assert_eq!(crate::common::code(&output), 0, "{warm}");
    assert_eq!(warm["cache"][0]["target"], "app-types", "{warm}");
    assert_eq!(warm["cache"][0]["decision"], "hit", "{warm}");
    fs::write(
        sample.dir.path().join("app/excluded.ts"),
        "export const excluded = 1;\n",
    )
    .unwrap();
    let doc = gate(&sample, &["--changed"], 3);
    let types = &doc["rungs"][1];
    assert_eq!(types["status"], "could-not-run", "{doc}");
    assert!(
        types["details"]["diagnostics"]
            .to_string()
            .contains("app/excluded.ts"),
        "{doc}"
    );
}
