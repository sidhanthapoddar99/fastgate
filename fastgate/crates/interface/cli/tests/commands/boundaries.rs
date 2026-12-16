//! The public entry check, explicit test scopes and the three location warnings.

use crate::common::{Sample, code, commit};
use serde_json::Value;
use std::fs;

const CONFIG: &str = r#"
[boundary.client]
paths = ["apps/web/**", "apps/admin/**"]

[boundary.server]
paths = ["svc/**"]

[target.browser]
boundary = "client"
runner = "command"
command = ["true"]

[target.dashboard]
boundary = "client"
runner = "command"
command = ["true"]
selection = "opt-in"

[target.api]
boundary = "server"
runner = "command"
command = ["true"]
"#;

fn sample(warnings: &str) -> Sample {
    let sample = Sample::new();
    sample.write(
        "fastgate.toml",
        &format!("{CONFIG}\n[warnings]\n{warnings}"),
    );
    for name in [
        "apps/web/view.js",
        "apps/admin/panel.js",
        "svc/main.go",
        "outside/extra.rs",
    ] {
        sample.write(name, "");
    }
    commit(sample.dir.path(), "two boundaries");
    sample
}

fn warning(doc: &Value, code: &str) -> bool {
    doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == code && d["severity"] == "warning")
}

fn selected(sample: &Sample, args: &[&str], want: &[&str]) -> Value {
    let (doc, out) = sample.json(args);
    assert_eq!(code(&out), 0, "{args:?}: {doc}");
    let mut names: Vec<_> = doc["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["name"].as_str().unwrap())
        .collect();
    names.sort();
    assert_eq!(names, want, "{doc}");
    doc
}

#[test]
fn missing_project_stops_project_work_before_opening_the_home_and_names_init() {
    let sample = Sample::without_home();
    fs::remove_file(sample.dir.path().join("fastgate.toml")).unwrap();
    for args in [
        &["run"][..],
        &["gate"],
        &["check"],
        &["plan"],
        &["lint"],
        &["typecheck"],
        &["why", "browser"],
        &["times"],
        &["last"],
        &["drift"],
        &["status"],
        &["config", "show"],
        &["config", "explain", "browser", "test.budget"],
        &["config", "migrate", "--dry-run"],
    ] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 2, "{args:?}: {doc}");
        assert_eq!(doc["diagnostics"][0]["code"], "FG2043", "{args:?}: {doc}");
        assert!(doc.to_string().contains("fastgate init"), "{doc}");
        assert!(!sample.home.path().join("fastgate").exists(), "{args:?}");
    }
}

#[test]
fn machine_and_reference_commands_work_outside_a_project() {
    let sample = Sample::new();
    fs::remove_file(sample.dir.path().join("fastgate.toml")).unwrap();
    for args in [
        &["help"][..],
        &["--version"],
        &["run", "--help"],
        &["--skill"],
        &["schema", "run"],
        &["explain", "FG1001"],
        &["queue"],
        &["status", "--machine"],
        &["setup"],
        &["home", "status"],
        &["config", "migrate", "--global", "--dry-run"],
        &["db", "status"],
        &["doctor"],
        &["cache", "status"],
        &["uninstall", "--dry-run"],
        #[cfg(feature = "schema")]
        &["config", "schema"],
        #[cfg(feature = "schema")]
        &["config", "explain", "test.budget"],
    ] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 0, "{args:?}: {doc}");
    }
    let (doc, out) = sample.json(&[]);
    assert_eq!(code(&out), 2);
    assert_eq!(doc["diagnostics"][0]["code"], "FG1006", "{doc}");
    let (_, out) = sample.json(&["init", "--print"]);
    assert!(!crate::common::stdout(&out).contains("FG2043"));
}

#[test]
fn project_presence_uses_the_chosen_directory_and_stops_at_a_nested_checkout() {
    let sample = sample("");
    sample.write("outside/nested/.git/HEAD", "ref: refs/heads/main\n");
    sample.write("outside/nested/custom.toml", CONFIG);
    for args in [
        &["--dir", "outside/nested", "status"][..],
        &["--dir", "outside/nested", "plan", "--config", "custom.toml"],
    ] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 2, "{doc}");
        assert_eq!(doc["diagnostics"][0]["code"], "FG2043", "{doc}");
    }
    let (doc, out) = sample.json(&["--dir", "apps/web", "plan"]);
    assert_eq!(code(&out), 0, "{doc}");
}

#[test]
fn named_boundary_and_all_are_unions_including_opt_in_targets() {
    let sample = sample("");
    selected(
        &sample,
        &["run", "client", "browser"],
        &["browser", "dashboard"],
    );
    for args in [
        &["run", "--all"][..],
        &["--all"],
        &["run", "api", "client", "api"],
    ] {
        selected(&sample, args, &["api", "browser", "dashboard"]);
    }
    for args in [&["run", "--all", "api"], &["run", "missing", "browser"]] {
        let (doc, out) = sample.json(args);
        assert_eq!(code(&out), 2, "{doc}");
    }
}

#[test]
fn named_boundary_caps_changed_selection() {
    let sample = sample("");
    sample.write("apps/web/view.js", "new");
    sample.write("svc/main.go", "new");
    selected(&sample, &["run", "server", "--changed", "HEAD"], &["api"]);
}

#[test]
fn boundary_warnings_are_independent_and_the_root_is_a_valid_start() {
    let sample = sample("");
    let doc = selected(&sample, &["run", "api"], &["api"]);
    assert!(
        warning(&doc, "FG2046") && doc.to_string().contains("outside/extra.rs"),
        "{doc}"
    );
    assert!(
        !warning(&doc, "FG2044") && !warning(&doc, "FG2045"),
        "{doc}"
    );
    let doc = selected(&sample, &["run", "api", "--dir", "outside"], &["api"]);
    assert!(warning(&doc, "FG2044"), "{doc}");
    let doc = selected(&sample, &["run", "api", "--dir", "apps/web"], &["api"]);
    assert!(warning(&doc, "FG2045"), "{doc}");
    let doc = selected(
        &sample,
        &["run", "client", "--dir", "apps/admin"],
        &["browser", "dashboard"],
    );
    assert!(
        !warning(&doc, "FG2044") && !warning(&doc, "FG2045"),
        "{doc}"
    );
}

#[test]
fn boundary_warnings_can_be_suppressed_by_kind_or_by_directory() {
    for config in [
        "project-dir-check=false",
        "outside-boundaries=false\nother-boundary=false",
    ] {
        let sample = sample(config);
        for dir in ["outside", "apps/admin"] {
            let doc = selected(&sample, &["run", "api", "--dir", dir], &["api"]);
            assert!(
                !warning(&doc, "FG2044") && !warning(&doc, "FG2045"),
                "{doc}"
            );
            assert!(warning(&doc, "FG2046"), "{doc}");
        }
    }
    let sample = sample("unowned-code=false");
    let doc = selected(&sample, &["run", "api", "--dir", "outside"], &["api"]);
    assert!(!warning(&doc, "FG2046") && warning(&doc, "FG2044"), "{doc}");
}

#[test]
fn overlapping_folders_match_either_boundary_and_force_include_has_its_own_warning() {
    let sample = sample("");
    sample.write("apps/web/README.md", "a reference");
    let config = CONFIG.replace(
        "paths = [\"svc/**\"]",
        "paths = [\"svc/**\", \"apps/web/**\"]\ninclude = [\"apps/web/README.md\"]",
    );
    sample.write("fastgate.toml", &config);
    commit(
        sample.dir.path(),
        "a tracked document included by a second boundary",
    );
    let args = ["run", "api", "--dir", "apps/web"];
    let doc = selected(&sample, &args, &["api"]);
    assert!(warning(&doc, "FG2049") && warning(&doc, "FG2050"), "{doc}");
    assert!(doc.to_string().contains("apps/web/README.md"), "{doc}");
    assert!(!warning(&doc, "FG2045"), "{doc}");
    sample.write(
        "fastgate.toml",
        &format!("{config}\n[warnings]\ntracked-ignored=false\nforce-include=false\n"),
    );
    let doc = selected(&sample, &args, &["api"]);
    assert!(
        !warning(&doc, "FG2049") && !warning(&doc, "FG2050"),
        "{doc}"
    );
    assert!(warning(&doc, "FG2046"), "{doc}");
}

#[test]
fn an_unowned_or_default_ignored_edit_never_runs_the_whole_project() {
    let sample = sample("");
    sample.write("apps/web/README.md", "a reference");
    sample.write("outside/extra.rs", "external change");
    let doc = selected(&sample, &["run", "--changed", "HEAD"], &[]);
    assert_eq!(doc["width"], 0, "{doc}");
}

#[test]
fn a_literal_include_warns_even_before_the_file_is_added_to_git() {
    let sample = sample("");
    sample.write("apps/web/README.md", "pending");
    sample.write(
        "fastgate.toml",
        &format!("include = ['apps/web/README.md']\n{CONFIG}"),
    );
    let (doc, out) = sample.json(&["plan"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert!(!warning(&doc, "FG2049") && warning(&doc, "FG2050"), "{doc}");
    assert!(
        doc.to_string().contains("client → apps/web/README.md"),
        "{doc}"
    );
}
