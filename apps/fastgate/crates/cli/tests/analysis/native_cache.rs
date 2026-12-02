//! Declared typecheck passes through the Git selection, tools and checkout fence.

mod python;

use crate::common::{Sample, code, git, stdout};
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

pub(super) const TSC: &str = r#"
case "$PWD" in */app|*/peer) prefix=; top=.. ;; *) prefix=app/; top=. ;; esac
if [ "$1" = "--version" ]; then
    echo version >> "$top/.git/tsc.versions"
    if [ -f "$top/.git/wrong-tsc" ]; then echo 'Version 8.0.0'; else echo 'Version 7.0.2'; fi
    exit 0
fi
if [ -f "$top/.git/broken-tsc" ]; then exit 2; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
files() {
    printf '%s\n' "$PWD/${prefix}a.ts"
    if [ -f "${prefix}b.ts" ]; then printf '%s\n' "$PWD/${prefix}b.ts"; fi
    if [ -f "$top/shared/value.ts" ]; then realpath "$top/shared/value.ts"; fi
}
case "$*" in *--listFilesOnly*) files; exit 0 ;; esac
echo check >> "$top/.git/tsc.checks"
if grep -qs broken "${prefix}a.ts" "${prefix}b.ts" "$top/shared/value.ts"; then
    printf '%sa.ts(1,1): error TS2322: imported value has the wrong type\n' "$prefix"
    files
    exit 1
fi
files
"#;

fn fixture(extra: &str) -> Sample {
    let sample = Sample::new();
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
    copy
}

fn write_unit(root: &Path, name: &str, config: &mut String, extra: &str) {
    use std::fmt::Write;
    let dir = root.join(name);
    fs::create_dir(&dir).unwrap();
    for (file, data) in [
        ("tsc", TSC),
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
fn crosses_clones_after_reprobing_version_and_catches_a_local_type_error() {
    let sample = fixture("");
    let copy = clone(&sample);
    let first = run(&sample, sample.dir.path(), "0", 0, &[]);
    assert_eq!(decision(&first, "app-types"), "miss", "{first}");
    let repeat = run(&sample, copy.path(), "0", 0, &[]);
    assert_eq!(decision(&repeat, "app-types"), "hit", "{repeat}");
    assert_eq!(decision(&repeat, "peer-types"), "hit", "{repeat}");
    assert!(copy.path().join(".git/tsc.versions").exists());
    assert!(!copy.path().join(".git/tsc.checks").exists());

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
        run(&sample, root, "0", 0, named);
        let repeat = run(&sample, root, "0", 0, named);
        assert_eq!(decision(&repeat, "app-types"), "hit", "{repeat}");
        fs::write(root.join("shared/value.ts"), "export const broken = '';").unwrap();
        let edited = run(&sample, root, "0", 1, named);
        assert_eq!(decision(&edited, "app-types"), "miss", "{edited}");
    }
}

#[test]
fn normalized_typecheck_roots_cover_git_ignored_program_sources() {
    for name in ["./app", "app/", "."] {
        let sample = fixture("");
        let root = sample.dir.path();
        let path = root.join("fastgate.toml");
        let original = fs::read_to_string(&path).unwrap();
        let mut config = original.replace(r#"root = "app""#, &format!("root = {name:?}"));
        if name == "." {
            config = config
                .replacen(r#"executable = "./tsc""#, r#"executable = "./app/tsc""#, 1)
                .replacen(
                    r#"project-file = "tsconfig.json""#,
                    r#"project-file = "app/tsconfig.json""#,
                    1,
                );
        }
        fs::write(path, config).unwrap();
        fs::write(root.join("app/b.ts"), "export const value = 1;").unwrap();
        let named = &["app-types"];
        run(&sample, root, "0", 0, named);
        assert_eq!(
            decision(&run(&sample, root, "0", 0, named), "app-types"),
            "hit"
        );
        fs::write(root.join("app/b.ts"), "export const broken = '';").unwrap();
        let edited = run(&sample, root, "0", 1, named);
        assert_eq!(decision(&edited, "app-types"), "miss", "{edited}");
    }
}

#[test]
fn a_version_change_behind_unchanged_launcher_bytes_refuses_the_pass() {
    let sample = fixture("");
    let root = sample.dir.path();
    let named = &["app-types"];
    run(&sample, root, "0", 0, named);
    fs::write(root.join(".git/wrong-tsc"), "").unwrap();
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
    fs::write(root.join(".git/broken-tsc"), "").unwrap();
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
    run(&sample, root, "0", 0, named);
    let marker = root.join(".git/broken-tsc");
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
