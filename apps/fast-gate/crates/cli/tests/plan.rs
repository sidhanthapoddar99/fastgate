//! `fast-gate plan` on a small project in a real git repo.

mod common;

use common::{Sample, code, stdout};
use serde_json::Value;
use std::fs;
use std::path::Path;
use std::process::Command;

const CONFIG: &str = r#"
[selection]
ignore-untracked = ["Binary/**"]

[[rule]]
paths = ["**/README.md", "docs/**"]
ignore = true

[[rule]]
paths = ["lib/**"]
owner = "lib"

[[rule]]
paths = ["web/layout/**"]
owner = "layout"

[group.lib]
reaches = ["api", "web"]

[group.layout]
selects = ["web-focus"]

[target.api]
runner = "command"
command = ["true"]
owns = ["api/**"]
reads = ["docs/api.md"]

[target.web]
runner = "command"
command = ["true"]
owns = ["web/**"]

[target.web-focus]
runner = "command"
command = ["true"]
selection = "affected"
covered-by = ["web"]
"#;

/// git as an isolated child: only PATH, a HOME of its own and no user or system config, so a
/// calling hook's GIT_DIR cannot point a fixture at the caller's repository.
fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.invalid",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .status()
        .expect("git runs")
        .success();
    assert!(ok, "git {args:?} failed");
}

fn write(dir: &Path, path: &str) {
    let file = dir.join(path);
    fs::create_dir_all(file.parent().expect("a parent")).expect("folders");
    fs::write(file, path).expect("a file");
}

/// The sample with this file's config and a few sources committed on `main`, HEAD on `work`.
fn project() -> Sample {
    let s = Sample::new();
    let dir = s.dir.path();
    fs::write(dir.join("fast-gate.toml"), CONFIG).expect("config");
    for f in [
        "lib/a.rs",
        "api/b.py",
        "web/c.ts",
        "web/layout/d.ts",
        "README.md",
    ] {
        write(dir, f);
    }
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "project"]);
    git(dir, &["checkout", "-q", "-b", "work"]);
    s
}

fn names(doc: &Value, key: &str) -> Vec<String> {
    doc[key]
        .as_array()
        .expect("a list")
        .iter()
        .map(|t| t["name"].as_str().expect("a name").to_owned())
        .collect()
}

#[test]
fn without_a_change_set_the_plan_is_every_default_target() {
    let s = project();
    let (doc, out) = s.json(&["plan"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["outcome"], "full-run");
    assert_eq!(names(&doc, "targets"), ["api", "web"]);
    assert_eq!(doc["targets"][0]["tier"], "fast");
    assert_eq!(doc["targets"][0]["last_time"], Value::Null);
    let text = stdout(&s.run(&["plan"]));
    assert!(text.contains("never run"), "{text}");
}

#[test]
fn changes_since_a_ref_select_with_reasons() {
    let s = project();
    write(s.dir.path(), "lib/a.rs");
    fs::write(s.dir.path().join("lib/a.rs"), "changed").expect("an edit");
    let (doc, out) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["outcome"], "selected");
    assert_eq!(names(&doc, "targets"), ["api", "web"]);
    let reason = &doc["targets"][1]["reasons"][0];
    assert_eq!(reason["path"], "lib/a.rs");
    assert_eq!(reason["owner"], "lib");
    assert_eq!(reason["via"], serde_json::json!(["web"]));
    assert_eq!(reason["rule"]["glob"], "lib/**");
    assert_eq!(doc["targets"][1]["paths"], serde_json::json!(["lib/a.rs"]));
    assert!(doc["base"].as_str().is_some_and(|b| b.len() == 40));
}

#[test]
fn a_covered_target_is_listed_but_not_run() {
    let s = project();
    fs::write(s.dir.path().join("web/layout/d.ts"), "changed").expect("an edit");
    write(s.dir.path(), "web/c.ts");
    fs::write(s.dir.path().join("web/c.ts"), "changed").expect("an edit");
    let (doc, _) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(names(&doc, "targets"), ["web"]);
    assert_eq!(names(&doc, "covered"), ["web-focus"]);
    assert_eq!(doc["covered"][0]["covered_by"], "web");
}

#[test]
fn a_docs_only_change_and_no_change_say_what_a_run_would_exit() {
    let s = project();
    let (doc, out) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(code(&out), 0);
    assert_eq!(doc["outcome"], "nothing-changed");
    assert_eq!(doc["run_exit"], 3);
    fs::write(s.dir.path().join("README.md"), "changed").expect("an edit");
    let (doc, _) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(doc["outcome"], "all-ignored");
    assert_eq!(doc["run_exit"], 0);
    assert!(stdout(&s.run(&["plan", "--changed", "main"])).contains("a run passes with exit 0"));
}

#[test]
fn reads_win_over_an_ignored_path_and_untracked_ignores_hold() {
    let s = project();
    write(s.dir.path(), "docs/api.md");
    write(s.dir.path(), "Binary/setup.exe");
    let (doc, _) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(doc["paths"].as_array().expect("paths").len(), 1, "{doc:#}");
    assert_eq!(names(&doc, "targets"), ["api"]);
    assert_eq!(doc["targets"][0]["reasons"][0]["kind"], "reads");
    assert_eq!(doc["skipped_untracked"], 1);
    let text = stdout(&s.run(&["plan", "--changed", "main"]));
    assert!(text.contains("1 untracked path(s) left out"), "{text}");
    let (full, _) = s.json(&["plan"]);
    assert_eq!(full["skipped_untracked"], Value::Null);
}

#[test]
fn an_unowned_path_runs_every_default_target() {
    let s = project();
    write(s.dir.path(), "Makefile");
    let (doc, _) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(doc["outcome"], "unowned");
    assert_eq!(names(&doc, "targets"), ["api", "web"]);
    assert_eq!(doc["paths"][0]["fate"], "unowned");
}

#[test]
fn explain_shows_the_rule_the_lost_rules_and_the_targets() {
    let s = project();
    let (doc, out) = s.json(&["plan", "--explain", "web/layout/d.ts"]);
    assert_eq!(code(&out), 0);
    let path = &doc["paths"][0];
    assert_eq!(path["owner"], "layout");
    assert_eq!(path["shadowed"][0]["glob"], "web/**");
    assert_eq!(names(&doc, "targets"), ["web-focus"]);
    let text = stdout(&s.run(&["plan", "--explain", "./web/layout/d.ts"]));
    assert!(text.contains("also matches, but loses"), "{text}");
}

#[test]
fn paths_from_a_file_select_without_git() {
    let s = project();
    fs::write(s.dir.path().join("paths.txt"), "api/b.py\n").expect("a list");
    let (doc, _) = s.json(&["plan", "--paths-from", "paths.txt"]);
    assert_eq!(names(&doc, "targets"), ["api"]);
}

#[test]
fn paths_from_a_file_are_placed_against_the_root() {
    let s = project();
    let outside = s.dir.path().parent().expect("a parent").join("x.rs");
    let list = format!("api/b.py\n../other.rs\n{}\n", outside.display());
    fs::write(s.dir.path().join("paths.txt"), list).expect("a list");
    let (doc, _) = s.json(&["plan", "--paths-from", "paths.txt"]);
    assert_eq!(doc["outcome"], "unowned", "{doc:#}");
    let fates: Vec<&str> = doc["paths"]
        .as_array()
        .expect("paths")
        .iter()
        .map(|p| p["fate"].as_str().expect("a fate"))
        .collect();
    assert_eq!(fates, ["owned", "outside-root", "outside-root"]);
}

#[test]
fn the_follow_up_quotes_a_path_a_shell_would_split() {
    let s = project();
    write(s.dir.path(), "api/two words.py");
    let (doc, _) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(
        doc["next"][0],
        "fast-gate plan --explain 'api/two words.py'"
    );
}

#[test]
fn a_bad_ref_or_a_missing_merge_base_exits_2() {
    let s = project();
    let (doc, out) = s.json(&["plan", "--changed", "no-such-ref"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG3002");
    git(s.dir.path(), &["checkout", "-q", "--orphan", "island"]);
    git(s.dir.path(), &["commit", "-q", "-m", "island"]);
    let (doc, out) = s.json(&["plan", "--changed", "main"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG3003");
}

#[test]
fn an_invalid_model_exits_2_before_any_selection() {
    let s = project();
    let bad = CONFIG.replace(
        "reaches = [\"api\", \"web\"]",
        "reaches = [\"api\", \"ghost\"]",
    );
    fs::write(s.dir.path().join("fast-gate.toml"), bad).expect("config");
    let (doc, out) = s.json(&["plan"]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG4002");
}

#[test]
fn a_git_dir_naming_another_checkout_stops_with_exit_3_and_its_own_is_honoured() {
    let s = project();
    write(s.dir.path(), "Makefile");
    let other = project();
    let theirs = other.dir.path().join(".git");
    let out = s.run_env(
        &["plan", "--changed", "main", "--json"],
        &[("GIT_DIR", theirs.to_str().expect("UTF-8"))],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
    assert_eq!(code(&out), 3, "{doc:#}");
    assert_eq!(doc["diagnostics"][0]["code"], "FG3006");
    let ours = s.dir.path().join(".git");
    let out = s.run_env(
        &["plan", "--changed", "main", "--json"],
        &[("GIT_DIR", ours.to_str().expect("UTF-8"))],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["paths"][0]["path"], "Makefile");
}

#[test]
fn explaining_a_path_above_the_root_runs_every_default_target() {
    let s = project();
    let (doc, out) = s.json(&["plan", "--explain", "../sibling/README.md"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert_eq!(doc["outcome"], "unowned");
    assert_eq!(doc["paths"][0]["fate"], "outside-root");
    assert_eq!(names(&doc, "targets"), ["api", "web"]);
    let root = s.dir.path().canonicalize().expect("a root");
    let inside = root.join("web/layout/d.ts");
    let (doc, _) = s.json(&["plan", "--explain", inside.to_str().expect("UTF-8")]);
    assert_eq!(doc["paths"][0]["owner"], "layout");
}

#[test]
fn the_follow_up_for_a_project_below_the_git_root_climbs_out_for_an_outside_path() {
    let s = project();
    let dir = s.dir.path();
    fs::create_dir_all(dir.join("sub")).expect("a folder");
    fs::rename(dir.join("fast-gate.toml"), dir.join("sub/fast-gate.toml")).expect("a move");
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", "nest"]);
    git(dir, &["branch", "-f", "main"]);
    write(dir, "top.txt");
    let out = Command::new(env!("CARGO_BIN_EXE_fast-gate"))
        .args(["plan", "--changed", "main", "--json"])
        .current_dir(dir.join("sub"))
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("HOME", s.home.path())
        .env("FASTGATE_HOME", s.home.path().join("fastgate"))
        .output()
        .expect("the binary runs");
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a document");
    assert_eq!(doc["paths"][0]["fate"], "outside-root", "{doc:#}");
    let next = doc["next"][0].as_str().expect("a next step");
    assert_eq!(next, "fast-gate plan --explain ../top.txt");
}
