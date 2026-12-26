//! The selection half of `fastgate check`: names, globs and the boundaries against the tracked files.

use crate::common;
use crate::common::{Sample, code};
use std::fs;

/// A project with one boundary for every file.
fn with_boundary(text: &str) -> Sample {
    Sample::with_config(&[("boundaries/all.yaml", text)])
}

const BOUNDARY: &str = "paths: ['**']\ncustom:\n  t: { type: test, run: ['true'], reads: [] }\n";

#[test]
fn explicit_command_retry_flags_get_only_an_advisory_hint() {
    let s = with_boundary(
        "paths: ['**']
custom:
  enabled: { type: test, run: [pytest, --reruns, '2', '--junitxml={junit}'], reads: [], report: junit }
  disabled: { type: test, run: [vitest, run, --retry=0], reads: [] }
",
    );
    let (doc, out) = s.json(&["check"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let hints: Vec<_> = hint_text(&doc)
        .filter(|hint| hint.contains("enables retries"))
        .collect();
    assert_eq!(hints.len(), 1, "{doc:#}");
    let hint = hints[0];
    assert!(
        hint.contains("`all.enabled`") && hint.contains("`--reruns`"),
        "{hint}"
    );
}

fn codes(doc: &serde_json::Value) -> Vec<String> {
    doc["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .map(|d| d["code"].as_str().expect("a code").to_owned())
        .collect()
}

fn hint_text(doc: &serde_json::Value) -> impl Iterator<Item = &str> {
    doc["hints"]
        .as_array()
        .unwrap()
        .iter()
        .map(|hint| hint.as_str().unwrap())
}

#[test]
fn check_counts_unprintable_environment_names_without_disclosing_values() {
    let sample = with_boundary(BOUNDARY);
    let (doc, out) = sample.json_env(
        &["check"],
        &[("FIXTURE-NONIDENTIFIER", "fixture-private-value")],
    );
    assert_eq!(code(&out), 0, "{doc}");
    assert!(
        hint_text(&doc).any(|hint| hint.contains("names are not shell identifiers")),
        "{doc}"
    );
    assert!(!doc.to_string().contains("FIXTURE-NONIDENTIFIER"));
    assert!(!doc.to_string().contains("fixture-private-value"));
}

#[test]
fn the_boundaries_are_measured_against_the_tracked_files() {
    let gone = "paths: [gone/**]\n";
    let files = [
        ("boundaries/all.yaml", BOUNDARY),
        ("boundaries/gone.yaml", gone),
    ];
    let s = Sample::with_config(&files);
    let (doc, out) = s.json(&["check"]);
    assert_eq!(code(&out), 0, "warnings only: {doc:#}");
    assert_eq!(codes(&doc), ["FG4010"], "{doc:#}");
}

#[test]
fn outside_git_the_tree_half_could_not_run_and_never_passes() {
    let s = with_boundary(BOUNDARY);
    fs::remove_dir_all(s.dir.path().join(".git")).expect("no git");
    let (doc, out) = s.json(&["check"]);
    assert_eq!(code(&out), 2, "{doc:#}");
    assert_eq!(codes(&doc), ["FG3001"]);
}

#[test]
fn check_warns_for_the_local_file_in_a_linked_worktree_index() {
    let files = [
        ("boundaries/all.yaml", BOUNDARY),
        (".gitignore", "local/\n"),
    ];
    let sample = Sample::with_config(&files);
    common::commit(sample.dir.path(), "the config");
    let temp = tempfile::tempdir().expect("fixture");
    let checkout = temp.path().join("linked");
    common::git(
        sample.dir.path(),
        &[
            "worktree",
            "add",
            "--detach",
            checkout.to_str().expect("checkout path"),
            "HEAD",
        ],
    );
    let local = ".fastgate/local/fastgate.yaml";
    common::write(&checkout, local, "checks: { case-limit: 4s }\n");
    let check = || {
        let out = sample.run_in(&checkout, &["check", "--json"], &[]);
        assert_eq!(code(&out), 0, "warnings allowed");
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("check document");
        codes(&doc)
    };
    assert!(!check().iter().any(|code| code == "FG2026"));
    common::git(&checkout, &["add", "-f", "--", local]);
    assert!(check().iter().any(|code| code == "FG2026"));
}

const INTEGRATION_LAYOUTS: &[(&str, &str)] = &[
    (
        "Cargo.toml",
        "[workspace]\nmembers = ['many', 'merged']\n[workspace.package]\nedition = '2024'",
    ),
    ("many/src/lib.rs", ""),
    ("merged/src/lib.rs", ""),
    (
        "many/Cargo.toml",
        "[package]\nname = 'many'\nversion = '0.0.0'\nedition.workspace = true\n\
         [[test]]\nname = 'renamed'\npath = './tests/second/main.rs'\n\
         [[test]]\nname = 'custom'\npath = 'tests/custom.rs'\nharness = false\n\
         [[test]]\nname = 'disabled'\npath = 'tests/disabled.rs'\ntest = false",
    ),
    ("many/tests/first.rs", ""),
    ("many/tests/second/main.rs", ""),
    ("many/tests/second/helper.rs", ""),
    ("many/tests/common/mod.rs", ""),
    ("many/tests/custom.rs", ""),
    ("many/tests/disabled.rs", ""),
    ("many/benches/bench.rs", ""),
    (
        "merged/Cargo.toml",
        "[package]\nname = 'merged'\nversion = '0.0.0'\nautotests = false\n\
         [[test]]\nname = 'integration'\npath = 'tests/main.rs'",
    ),
    ("merged/tests/main.rs", ""),
    ("merged/tests/old_a.rs", ""),
    ("merged/tests/old_b.rs", ""),
];

#[test]
fn check_suggests_consolidating_tracked_integration_binaries() {
    let sample = with_boundary(BOUNDARY);
    let root = sample.dir.path();
    for &(path, content) in INTEGRATION_LAYOUTS {
        let file = root.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, content).unwrap();
    }
    common::git(root, &["add", "--", "Cargo.toml", "many", "merged"]);
    fs::write(root.join("many/tests/untracked.rs"), "").unwrap();

    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let hints: Vec<_> = hint_text(&doc)
        .filter(|hint| hint.contains("tracked integration-test binaries"))
        .collect();
    assert_eq!(hints.len(), 1, "{doc:#}");
    let hint = hints[0];
    assert!(
        hint.starts_with("many (many/Cargo.toml) has 2 tracked"),
        "{hint}"
    );
    assert!(
        hint.contains("`tests/main.rs`") && hint.contains("320 MB to 55 MB"),
        "{hint}"
    );

    let rendered = sample.run(&["check"]);
    let text = String::from_utf8(rendered.stdout).unwrap();
    assert_eq!(
        text.lines()
            .filter(|line| {
                line.starts_with("hint: ") && line.contains("tracked integration-test binaries")
            })
            .collect::<Vec<_>>(),
        [format!("hint: {hint}")]
    );
}

#[test]
fn check_names_a_missing_bunfig_relative_to_its_run_folder() {
    let sample = Sample::new();
    sample.write("web/package.json", "{\"private\":true}\n");
    sample.write("web/bunfig.toml", "[test]\n");
    sample.write("web/a.test.ts", "test('ok', () => {});\n");
    sample.config(&[(
        "boundaries/web.yaml",
        "language: typescript\npaths: [web/**]\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n  unit:\n    tool: bun\n    root: web\n    bunfig: web/bunfig.toml\n",
    )]);
    common::git(sample.dir.path(), &["add", "-A"]);

    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 2, "{doc:#}");
    assert!(codes(&doc).iter().any(|c| c == "FG2013"), "{doc:#}");
    let rendered = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["rendered"].as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        rendered.contains("web/bunfig.toml") && rendered.contains("bunfig: bunfig.toml"),
        "{rendered}"
    );

    sample.config(&[(
        "boundaries/web.yaml",
        "language: typescript\npaths: [web/**]\nlint: false\nformat: false\ntypecheck: false\n\
         test:\n  unit:\n    tool: bun\n    root: web\n    bunfig: bunfig.toml\n",
    )]);
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert!(!codes(&doc).iter().any(|c| c == "FG2013"), "{doc:#}");

    sample.config(&[
        (
            "recipes/make-bunfig.yaml",
            "run: [sh, -c, 'echo > web/gen.toml']\nreads: []\nwrites: [web/gen.toml]\n",
        ),
        (
            "boundaries/web.yaml",
            "language: typescript\npaths: [web/**]\nlint: false\nformat: false\ntypecheck: false\n\
             recipes: [make-bunfig]\n\
             test:\n  unit:\n    tool: bun\n    root: web\n    bunfig: gen.toml\n",
        ),
    ]);
    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    assert!(!codes(&doc).iter().any(|c| c == "FG2013"), "{doc:#}");
}

#[test]
fn check_hints_for_custom_without_reads_and_boundary_recipes() {
    let sample = Sample::new();
    sample.write("app/a.py", "def f() -> int:\n    return 1\n");
    sample.write("app/test_a.py", "def test_ok() -> None:\n    assert True\n");
    sample.config(&[
        (
            "recipes/prep.yaml",
            "run: [sh, -c, 'echo ok > app/built.txt']\nreads: [app/a.py]\nwrites: [app/built.txt]\n",
        ),
        (
            "boundaries/app.yaml",
            "language: python\npaths: [app/**]\nlint: false\nformat: false\ntypecheck: false\n\
             recipes: [prep]\n\
             test:\n  unit: { tool: pytest }\n\
             custom:\n  \
               no-reads: { type: check, run: [sh, -c, 'true'] }\n  \
               always: { type: check, run: [sh, -c, 'true'], reuse: false }\n  \
               declared: { type: check, run: [sh, -c, 'true'], reads: [], recipes: [prep] }\n",
        ),
    ]);
    common::git(sample.dir.path(), &["add", "-A"]);

    let (doc, out) = sample.json(&["check"]);
    assert_eq!(code(&out), 0, "{doc:#}");
    let hints: Vec<_> = hint_text(&doc).collect();
    assert!(
        hints
            .iter()
            .any(|h| h.contains("app.no-reads") && h.contains("names no `reads`")),
        "expected missing-reads hint for app.no-reads: {hints:#?}"
    );
    assert!(
        !hints
            .iter()
            .any(|h| h.contains("app.always") && h.contains("names no `reads`")),
        "reuse: false should not get missing-reads hint: {hints:#?}"
    );
    assert!(
        !hints
            .iter()
            .any(|h| h.contains("app.declared") && h.contains("names no `reads`")),
        "explicit reads: [] should not get missing-reads hint: {hints:#?}"
    );
    assert!(
        hints
            .iter()
            .any(|h| h.contains("prep") && h.contains("app.no-reads") && h.contains("app.always")),
        "expected boundary-recipes hint for customs missing prep: {hints:#?}"
    );
    assert!(
        !hints
            .iter()
            .any(|h| h.contains("prep") && h.contains("app.declared")),
        "custom listing prep itself should not be named in boundary-recipes hint: {hints:#?}"
    );
}
