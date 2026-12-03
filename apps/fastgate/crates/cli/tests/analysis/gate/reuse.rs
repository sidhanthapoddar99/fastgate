//! Two independent native projects that can share a gate without sharing a tool verdict.

mod review;

use super::{gate, git, guard_off};
use crate::common::{
    LIGHT_JOBS, Sample, code, fx_shadow,
    warm::{assert_hit, settle_inputs, until_hit},
};
use serde_json::Value;
use std::{fmt::Write, fs, path::Path, process::Command};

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
        "{before}fixture_recorded=1\ntop=${{PWD%/*}}\nif [ \"${{FG_FIXTURE_NO_CALL_FILES:-}}\" != 1 ]; then\n  mktemp \"${{FASTGATE_HOME%/*}}/fixture-calls/${{top##*/}}/{tool}.XXXXXX\" >/dev/null || exit 2\nfi\n{after}"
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

fn recorded_gate(sample: &Sample, flags: &[&str], expected: i32) -> Value {
    let args = [&["gate"][..], flags].concat();
    let path = fx_shadow::path(sample);
    let (doc, out) = sample.json_with_closed_inheritance(&args, &tree_environment(&path));
    assert_eq!(code(&out), expected, "{doc}");
    doc
}

fn tree_environment(path: &str) -> [(&str, &str); 4] {
    [
        LIGHT_JOBS,
        ("FASTGATE_CACHE_SAMPLE_BPS", "0"),
        ("PATH", path),
        ("FG_FIXTURE_NO_CALL_FILES", "1"),
    ]
}

fn traced_repeat(sample: &Sample) -> Value {
    let trace = sample.views.path().join("native-execve");
    let fixture = sample.command();
    let path = fx_shadow::path(sample);
    let out = Command::new("/usr/bin/python3")
        .args([
            "-c",
            "import subprocess, sys; sys.exit(subprocess.call(sys.argv[1:], close_fds=True))",
            "/usr/bin/strace",
            "-f",
            "-e",
            "trace=execve",
            "-o",
        ])
        .arg(&trace)
        .arg(fixture.get_program())
        .args(["gate", "--all", "--json"])
        .current_dir(sample.dir.path())
        .env_clear()
        .envs(
            fixture
                .get_envs()
                .filter_map(|(name, value)| Some((name, value?))),
        )
        .envs(tree_environment(&path))
        .output()
        .unwrap();
    assert_eq!(code(&out), 0, "{}", String::from_utf8_lossy(&out.stdout));
    let doc = serde_json::from_slice(&out.stdout).unwrap();
    assert_decisions(&doc, "hit", "hit");
    let calls = fs::read_to_string(trace).unwrap();
    assert!(calls.contains("execve("));
    for tool in ["oxlint", "oxfmt", "tsc"] {
        let argument = format!(r#""./{tool}""#);
        assert!(
            !calls.lines().any(|line| line.contains(&argument)),
            "the warmed gate ran {tool}: {doc}"
        );
    }
    doc
}

fn native_cache_matches(doc: &Value, accept: impl Fn(&str, &Value) -> bool) -> bool {
    [(0, &["lint", "format"][..]), (1, &["types"][..])]
        .into_iter()
        .all(|(rung, suffixes)| {
            let notes = &doc["rungs"][rung]["details"]["cache"];
            ["app", "peer"].into_iter().all(|name| {
                suffixes.iter().all(|suffix| {
                    let target = format!("{name}-{suffix}");
                    notes.as_array().is_some_and(|notes| {
                        notes
                            .iter()
                            .any(|note| note["target"] == target && accept(name, note))
                    })
                })
            })
        })
}

fn assert_decisions(doc: &Value, app: &str, peer: &str) {
    assert!(
        native_cache_matches(doc, |name, note| {
            note["decision"] == if name == "app" { app } else { peer }
        }),
        "expected {app} for app and {peer} for peer: {doc}"
    );
}

#[test]
fn cached_native_units_keep_coverage_and_an_edit_misses_only_its_units() {
    if guard_off() {
        return;
    }
    let sample = fixture(|_, _| {});
    fx_shadow::enable_reuse(&sample);
    until_hit(
        &sample,
        &[],
        || recorded_gate(&sample, RUN, 0),
        |doc| {
            let tests = doc["rungs"][2]["details"]["cache"].as_array();
            native_cache_matches(doc, |_, note| note["decision"] == "hit")
                && tests.is_some_and(|notes| {
                    notes.len() == 2 && notes.iter().all(|note| note["decision"] == "hit")
                })
        },
    );
    let repeat = traced_repeat(&sample);
    assert_decisions(&repeat, "hit", "hit");

    fs::write(sample.dir.path().join("unused.txt"), "unread fixture").unwrap();
    let unrelated = recorded_gate(&sample, RUN, 0);
    assert_decisions(&unrelated, "hit", "hit");
    fs::write(
        sample.dir.path().join("app/a.ts"),
        "export const value = 3;\n",
    )
    .unwrap();
    let edited = recorded_gate(&sample, RUN, 0);
    assert_decisions(&edited, "miss", "hit");
}

#[test]
fn a_cached_typecheck_cannot_credit_an_unchecked_declared_input() {
    if guard_off() {
        return;
    }
    let sample = fixture(|_, _| {});
    settle_inputs(&sample, &[]);
    gate(&sample, RUN, 0);
    assert_hit(
        {
            let (warm, output) = sample.json_env(
                &["typecheck", "--changed", "HEAD~1", "app-types"],
                &[("FASTGATE_CACHE_SAMPLE_BPS", "0")],
            );
            assert_eq!(code(&output), 0, "{warm}");
            warm
        },
        |doc| doc["cache"][0]["target"] == "app-types" && doc["cache"][0]["decision"] == "hit",
    );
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
