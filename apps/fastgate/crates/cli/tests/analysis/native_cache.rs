//! Declared typecheck passes through the Git selection, tools and checkout fence.

mod fifo;
mod python;
mod resolution;
mod shadow;

pub(super) use resolution::{TSC, probe_controls, recorded_tsc};

use crate::common::{
    Sample, code, git, stdout,
    warm::{assert_hit, settle_inputs},
};
use serde_json::Value;
use std::{fs, path::Path};

const TARGETS: &str = r#"
[project]
id = "native-cache"
[share]
memory = "512MiB"
[target.app-tests]
runner = "command"
command = ["true"]
owns = ["app/**"]
[target.peer-tests]
runner = "command"
command = ["true"]
owns = ["peer/**"]
"#;

fn fixture(extra: &str) -> Sample {
    configure(Sample::new(), extra)
}

fn configure(sample: Sample, extra: &str) -> Sample {
    let dir = sample.dir.path();
    let mut config = TARGETS.to_owned();
    for name in ["app", "peer"] {
        write_unit(
            dir,
            name,
            &mut config,
            if name == "app" { extra } else { "" },
        );
    }
    fs::write(dir.join("fastgate.toml"), config).unwrap();
    probe_controls(&sample, dir);
    commit(dir);
    sample
}

fn commit(root: &Path) {
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "native units"]);
    fs::write(root.join("whole-tree"), "an unowned path").unwrap();
    git(root, &["add", "whole-tree"]);
    git(root, &["commit", "-qm", "select the full native units"]);
}

fn clone(sample: &Sample) -> tempfile::TempDir {
    let root = sample.dir.path();
    let copy = tempfile::tempdir().unwrap();
    git(root, &["clone", "-q", ".", copy.path().to_str().unwrap()]);
    fs::copy(
        root.join(".git/info/exclude"),
        copy.path().join(".git/info/exclude"),
    )
    .unwrap();
    probe_controls(sample, copy.path());
    copy
}

fn write_unit(root: &Path, name: &str, config: &mut String, extra: &str) {
    use std::fmt::Write;
    let dir = root.join(name);
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("tsc"), recorded_tsc()).unwrap();
    for (file, data) in [
        ("a.ts", "export const value = 1;\n"),
        ("tsconfig.json", "{}"),
        (".gitignore", "b.ts\n"),
    ] {
        fs::write(dir.join(file), data).unwrap();
    }
    writeln!(
        config,
        r#"
[target.{name}-types]
rung = "typecheck"
runner = "tsc"
root = "{name}"
version = "7.0.2"
executable = "./tsc"
launcher = ["sh"]
follows = ["{name}-tests"]
cache-inputs = "declared"
project-file = "tsconfig.json"
{extra}
"#
    )
    .unwrap();
}

fn run(sample: &Sample, root: &Path, rate: &str, expected: i32, args: &[&str]) -> Value {
    invoke(sample, root, rate, expected, args, &[])
}

fn invoke(
    sample: &Sample,
    root: &Path,
    rate: &str,
    expected: i32,
    args: &[&str],
    env: &[(&str, &Path)],
) -> Value {
    let output = sample
        .command()
        .current_dir(root)
        .args(["typecheck", "--changed", "HEAD^", "--json"])
        .args(args)
        .env("FASTGATE_CACHE_SAMPLE_BPS", rate)
        .envs(env.iter().copied())
        .output()
        .unwrap();
    assert_eq!(code(&output), expected, "{}", stdout(&output));
    serde_json::from_slice(&output.stdout).unwrap()
}

fn decision<'a>(doc: &'a Value, name: &str) -> &'a str {
    doc["cache"]
        .as_array()
        .unwrap()
        .iter()
        .find(|note| note["target"] == name)
        .unwrap()["decision"]
        .as_str()
        .unwrap()
}

#[test]
fn neon_native_check_redacts_a_secret_in_a_changed_input_path() {
    let sample = fixture("");
    let root = sample.dir.path();
    let secret = "neon-fg-native-api-token";
    let path = format!("app/cache-{secret}.ts");
    fs::write(root.join(&path), "export const input = 1;").unwrap();
    git(root, &["add", &path]);
    let check = || {
        sample.json_env(
            &["typecheck", "--changed", "HEAD^", "app-types"],
            &[("API_TOKEN", secret), ("FASTGATE_CACHE_SAMPLE_BPS", "0")],
        )
    };
    let (first, out) = check();
    assert_eq!(code(&out), 0, "{first}");
    assert_eq!(decision(&first, "app-types"), "miss");
    fs::write(root.join(path), "export const input = 2;").unwrap();
    let (edited, out) = check();
    assert_eq!(code(&out), 0, "{edited}");
    assert_eq!(decision(&edited, "app-types"), "miss");
    let reason = edited["cache"][0]["why"].as_str().unwrap();
    assert!(
        !reason.contains(secret),
        "the cache reason leaked the synthetic token"
    );
    assert!(reason.contains("app/cache-[redacted].ts"), "{reason}");
}

#[test]
fn crosses_clones_and_catches_a_local_type_error() {
    let sample = fixture("");
    let copy = clone(&sample);
    settle_inputs(&sample, &[copy.path()]);
    let first = run(&sample, sample.dir.path(), "0", 0, &[]);
    assert_eq!(decision(&first, "app-types"), "miss", "{first}");
    assert_hit(run(&sample, copy.path(), "0", 0, &[]), |doc| {
        ["app-types", "peer-types"]
            .iter()
            .all(|name| decision(doc, name) == "hit")
    });
    assert_eq!(resolution::checks(&sample, copy.path()), 0);

    fs::write(copy.path().join("app/a.ts"), "broken").unwrap();
    let edited = run(&sample, copy.path(), "0", 1, &[]);
    assert_eq!(decision(&edited, "app-types"), "miss", "{edited}");
    assert_eq!(decision(&edited, "peer-types"), "hit", "{edited}");
}

#[test]
fn owned_shared_files_in_reads_and_follows_invalidate_even_a_named_opt_in_unit() {
    for (reads, reaches) in [
        ("reads = [\"shared/**\"]", ""),
        ("", "reaches = [\"app-tests\"]"),
    ] {
        let sample = fixture(&format!("selection = \"opt-in\"\n{reads}"));
        let root = sample.dir.path();
        let config = root.join("fastgate.toml");
        let mut text = fs::read_to_string(&config).unwrap();
        text.push_str(&format!(
            r#"
[target.shared-tests]
runner = "command"
command = ["true"]
owns = ["shared/**"]
{reaches}
"#
        ));
        fs::write(&config, text).unwrap();
        fs::create_dir(root.join("shared")).unwrap();
        fs::write(root.join("shared/value.ts"), "export const value = 1;").unwrap();
        git(root, &["add", "shared"]);
        let named = &["app-types"];
        settle_inputs(&sample, &[]);
        run(&sample, root, "0", 0, named);
        assert_hit(run(&sample, root, "0", 0, named), |doc| {
            decision(doc, "app-types") == "hit"
        });
        fs::write(root.join("shared/value.ts"), "export const broken = '';").unwrap();
        let edited = run(&sample, root, "0", 1, named);
        assert_eq!(decision(&edited, "app-types"), "miss", "{edited}");
    }
}

const ROOT_VARIANTS: [(&str, &str); 3] = [
    ("leading-dot-types", "./app"),
    ("trailing-slash-types", "app/"),
    ("workspace-types", "."),
];

fn configure_root_variants(root: &Path) {
    use std::fmt::Write;

    let path = root.join("fastgate.toml");
    let original = fs::read_to_string(&path).unwrap();
    let (base, units) = original.split_once("[target.app-types]").unwrap();
    let (app, _) = units.split_once("[target.peer-types]").unwrap();
    let mut config = base.to_owned();
    for (target, name) in ROOT_VARIANTS {
        let mut unit = app.replace(r#"root = "app""#, &format!("root = {name:?}"));
        if name == "." {
            unit = unit
                .replace(r#"executable = "./tsc""#, r#"executable = "./app/tsc""#)
                .replace(
                    r#"project-file = "tsconfig.json""#,
                    r#"project-file = "app/tsconfig.json""#,
                );
        }
        writeln!(config, "[target.{target}]{unit}").unwrap();
    }
    fs::write(path, config).unwrap();
}

#[test]
fn normalized_typecheck_roots_cover_git_ignored_program_sources() {
    let sample = fixture("");
    let root = sample.dir.path();
    configure_root_variants(root);
    let ignored = root.join("app/b.ts");
    fs::write(&ignored, "export const value = 1;").unwrap();
    settle_inputs(&sample, &[]);
    let cold = run(&sample, root, "0", 0, &[]);
    let checks = resolution::checks(&sample, root);
    assert_eq!(checks, ROOT_VARIANTS.len(), "{cold}");
    let repeat = assert_hit(run(&sample, root, "0", 0, &[]), |doc| {
        ROOT_VARIANTS
            .iter()
            .all(|(name, _)| decision(doc, name) == "hit")
    });
    assert_eq!(resolution::checks(&sample, root), checks, "{repeat}");
    fs::write(ignored, "export const broken = '';").unwrap();
    let edited = run(&sample, root, "0", 1, &[]);
    for (target, _) in ROOT_VARIANTS {
        assert_eq!(decision(&cold, target), "miss", "{cold}");
        assert_eq!(decision(&edited, target), "miss", "{edited}");
        let unit = edited["units"]
            .as_array()
            .unwrap()
            .iter()
            .find(|unit| unit["name"] == target)
            .expect("the named typechecker reported a fresh verdict");
        assert_eq!(unit["status"], "failed", "{unit}");
        assert_eq!(unit["findings"][0]["rule"], "TS2322", "{unit}");
    }
}

#[test]
fn a_version_change_behind_unchanged_launcher_bytes_refuses_the_pass() {
    let sample = fixture("");
    let root = sample.dir.path();
    let named = &["app-types"];
    settle_inputs(&sample, &[]);
    run(&sample, root, "0", 0, named);
    assert_hit(run(&sample, root, "0", 0, named), |doc| {
        decision(doc, "app-types") == "hit"
    });
    fs::write(root.join(resolution::BAD_VERSION), "").unwrap();
    let changed = run(&sample, root, "0", 3, named);
    assert_eq!(decision(&changed, "app-types"), "miss", "{changed}");
    assert!(
        changed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == "FG9003"),
        "{changed}"
    );
}

#[test]
fn managed_shim_is_fresh_even_when_its_version_matches() {
    let sample = fixture("");
    let root = sample.dir.path();
    let dir = root.join("app/shims");
    fs::create_dir(&dir).unwrap();
    fs::copy(root.join("app/tsc"), dir.join("tsc")).unwrap();
    let path = root.join("fastgate.toml");
    let config = fs::read_to_string(&path)
        .unwrap()
        .replacen("./tsc", "./shims/tsc", 1);
    fs::write(path, config).unwrap();
    let named = &["app-types"];
    assert_eq!(
        decision(&run(&sample, root, "0", 0, named), "app-types"),
        "unkeyable"
    );
    fs::write(root.join(resolution::BAD_CHECK), "").unwrap();
    assert_eq!(
        decision(&run(&sample, root, "0", 3, named), "app-types"),
        "unkeyable"
    );
}

#[test]
fn a_sampled_not_run_disables_the_old_pass() {
    let sample = fixture("");
    let root = sample.dir.path();
    let named = &["app-types"];
    settle_inputs(&sample, &[]);
    run(&sample, root, "0", 0, named);
    let marker = root.join(resolution::BAD_CHECK);
    fs::write(&marker, "").unwrap();
    let sample_run = run(&sample, root, "10000", 3, named);
    assert_eq!(decision(&sample_run, "app-types"), "miss", "{sample_run}");
    fs::remove_file(marker).unwrap();
    let retry = run(&sample, root, "0", 0, named);
    assert_eq!(decision(&retry, "app-types"), "unkeyable", "{retry}");

    let enabled = sample.run(&["cache", "enable", "target:native:app-types", "--json"]);
    assert_eq!(code(&enabled), 0, "{}", stdout(&enabled));
    let document: Value = serde_json::from_slice(&enabled.stdout).unwrap();
    assert_eq!(document["enable"]["state"], "cleared", "{document}");
    let rebuilt = run(&sample, root, "0", 0, named);
    assert_eq!(decision(&rebuilt, "app-types"), "miss", "{rebuilt}");
    assert!(
        rebuilt["cache"][0]["why"]
            .as_str()
            .unwrap()
            .contains("predates re-enabling"),
        "{rebuilt}"
    );
    let reused = run(&sample, root, "0", 0, named);
    assert_eq!(decision(&reused, "app-types"), "hit", "{reused}");
}
