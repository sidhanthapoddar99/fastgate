//! Loading whole project configs from disk: finding the file, the model it builds, and the
//! file, line and key of every fault.

use fast_gate_config::{Find, LoadOptions, Loaded, Run};
use fast_gate_diag::Diagnostic;
use fast_gate_select::{GroupEdges, RuleAction, RuleOrigin, SelectionKind, Tier};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name)
}

/// A project folder holding these files.
fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("temp dir");
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
        std::fs::write(path, text).expect("write");
    }
    dir
}

fn load(find: Find) -> Result<Loaded, Vec<Diagnostic>> {
    fast_gate_config::load(&LoadOptions::files_only(find))
}

fn errors(files: &[(&str, &str)]) -> Vec<Diagnostic> {
    let dir = project(files);
    load(Find::Upward(dir.path().into())).expect_err("the config is bad")
}

/// (code, file, line, key) of each diagnostic.
fn places(diags: &[Diagnostic]) -> Vec<(&'static str, String, u32, String)> {
    diags
        .iter()
        .map(|d| {
            let loc = d.location.as_ref().expect("every config error is located");
            (
                d.code.id,
                loc.file.display().to_string(),
                loc.line.expect("a line"),
                loc.key.clone().unwrap_or_default(),
            )
        })
        .collect()
}

#[test]
fn the_sample_with_every_key_loads_into_the_model() {
    let loaded = load(Find::Upward(fixture("every-key"))).expect("loads");
    let c = &loaded.config;
    assert_eq!(c.project_id.as_deref(), Some("sample"));
    assert_eq!(c.budget, Duration::from_secs(30));
    let m = &c.model;
    // Explicit rules in file order, then one rule per target `owns`, in target-name order.
    let origins: Vec<_> = m.rules.iter().map(|r| r.origin.clone()).collect();
    assert_eq!(
        origins,
        [
            RuleOrigin::Explicit,
            RuleOrigin::Explicit,
            RuleOrigin::Explicit,
            RuleOrigin::Explicit,
            RuleOrigin::Owns {
                target: "agent-protocol".into()
            },
            RuleOrigin::Owns {
                target: "platform-api".into()
            },
        ]
    );
    assert_eq!(m.rules[1].action, RuleAction::Ignore);
    assert_eq!(m.rules[2].except[0].glob, "apps/**");
    let first = &m.rules[0];
    assert_eq!(first.action, RuleAction::Owner("agent-protocol".into()));
    assert_eq!(first.source.file, Path::new("fast-gate.toml"));
    assert_eq!(first.source.line, Some(14));
    assert_eq!(first.paths[0].source.line, Some(15));
    assert_eq!(
        first.paths[0].source.key.as_deref(),
        Some("rule[0].paths[0]")
    );
    assert_eq!(
        m.rules[5].source.key.as_deref(),
        Some("target.platform-api.owns")
    );
    assert_eq!(
        m.groups["web-editor"].edges,
        GroupEdges::Selects(vec!["web-frontend".into()])
    );
    let api = &m.targets["platform-api"];
    assert_eq!(api.tier, Tier::Heavy);
    assert_eq!(api.reaches, ["agent-protocol"]);
    assert_eq!(api.reads[0].source.line, Some(46));
    assert_eq!(m.targets["agent-protocol"].tier, Tier::Fast);
    assert_eq!(m.targets["web-frontend"].selection, SelectionKind::Affected);
    assert_eq!(m.targets["web-frontend"].covered_by, ["web-browser"]);
    assert_eq!(m.targets["web-browser"].selection, SelectionKind::OptIn);
    assert_eq!(m.ignore_untracked.len(), 2);
    assert_eq!(
        c.runs["platform-api"],
        Run::Command {
            argv: vec!["./ctl".into(), "test".into(), "platform-api".into()]
        }
    );
}

#[test]
fn the_file_is_found_from_a_folder_below_the_root() {
    let dir = project(&[
        (
            "fast-gate.toml",
            "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\n",
        ),
        ("apps/x/.keep", ""),
    ]);
    let loaded = load(Find::Upward(dir.path().join("apps/x"))).expect("loads");
    assert_eq!(loaded.root, dir.path());
    let named = load(Find::File(dir.path().join("fast-gate.toml"))).expect("loads");
    assert_eq!(named.root, dir.path());
}

#[test]
fn no_file_is_its_own_error() {
    let dir = project(&[]);
    let err = load(Find::Upward(dir.path().into())).expect_err("no file");
    assert_eq!(err[0].code.id, "FG2001");
}

#[test]
fn every_kind_of_fault_names_its_file_line_and_key() {
    let text = r#"[defaults]
budget = "30"
tier = "warm"

[[rule]]
paths = ["a/**"]

[[rule]]
paths = ["b/**"]
owner = "t"
ignore = true

[[rule]]
paths = []
owner = "t"

[group.g]
description = "no edges"

[target.t]
runner = "command"
reaches = "u"

[target.u]
runner = "command"
ownz = ["u/**"]

[target."@bad"]
runner = "command"
command = ["x"]
"#;
    // Read faults come first; a file with read faults is not resolved, so fix them and reload.
    let read = errors(&[("fast-gate.toml", text)]);
    assert_eq!(
        places(&read),
        [
            ("FG2013", "fast-gate.toml".into(), 3, "defaults.tier".into()),
            (
                "FG2011",
                "fast-gate.toml".into(),
                22,
                "target.t.reaches".into()
            ),
            (
                "FG2010",
                "fast-gate.toml".into(),
                26,
                "target.u.ownz".into()
            ),
        ]
    );
    let text = text
        .replace("tier = \"warm\"", "tier = \"fast\"")
        .replace("reaches = \"u\"", "reaches = [\"u\"]")
        .replace("ownz", "owns");
    let resolved = errors(&[("fast-gate.toml", &text)]);
    assert_eq!(
        places(&resolved),
        [
            (
                "FG2014",
                "fast-gate.toml".into(),
                2,
                "defaults.budget".into()
            ),
            ("FG2015", "fast-gate.toml".into(), 5, "rule[0]".into()),
            ("FG2015", "fast-gate.toml".into(), 8, "rule[1]".into()),
            ("FG2013", "fast-gate.toml".into(), 13, "rule[2]".into()),
            ("FG2016", "fast-gate.toml".into(), 17, "group.g".into()),
            (
                "FG2020",
                "fast-gate.toml".into(),
                28,
                "target.\"@bad\"".into()
            ),
            (
                "FG2012",
                "fast-gate.toml".into(),
                20,
                "target.t.command".into()
            ),
            (
                "FG2012",
                "fast-gate.toml".into(),
                24,
                "target.u.command".into()
            ),
        ]
    );
}

#[test]
fn a_syntax_error_is_located() {
    let err = errors(&[("fast-gate.toml", "[target.t]\nrunner = \n")]);
    assert_eq!(places(&err)[0].0, "FG2003");
    assert_eq!(places(&err)[0].2, 2);
}
