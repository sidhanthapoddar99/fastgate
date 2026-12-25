//! Strict mode proof tests: loader path isolation, non-identifier removal, the names that
//! `variables.keep` hands on, and exact environment sets across all five launch kinds.

use super::reuse::{PROBE, Project, UNIT, app, env_dump};
use crate::common::{document, write, write_script};
use std::collections::BTreeMap;

const STRICT: &str = "checks: { variables: { mode: strict, keep: [ALLOWED_PASS] } }\n";
/// Leaves its variables in the file that its first word names.
const DUMP: &str = "import os, pathlib, sys; pathlib.Path(sys.argv[1]).write_text(chr(0).join(f'{k}={v}' for k, v in sorted(os.environ.items())))";
/// [`DUMP`] in a config, where a brace that names no value is two.
fn dump() -> String {
    DUMP.replace('{', "{{").replace('}', "}}")
}

/// What a shell holds besides: names that belong to a session, and two that no shell takes for the
/// name of a variable.
const AMBIENT: [(&str, &str); 13] = [
    ("ALLOWED_PASS", "pass-val"),
    ("AMBIENT_EXTRA", "should-not-leak"),
    ("USER", "alice"),
    ("XDG_CONFIG_HOME", "/tmp/xdg-ambient"),
    ("DISPLAY", ":99"),
    ("TERM", "xterm-256color"),
    ("COLORTERM", "truecolor"),
    ("LD_LIBRARY_PATH", "/ambient-ld"),
    ("SSL_CERT_FILE", "/ambient-ssl"),
    ("my-mode", "bad-non-ident"),
    ("BASH_FUNC_helper%%", "() { echo bad; }"),
    // The shell's own choice reaches no launch: fastgate sets these where Cargo starts.
    ("MISE_AUTO_INSTALL", "1"),
    ("MISE_NOT_FOUND_AUTO_INSTALL", "1"),
];

fn is_allowed_base(name: &str) -> bool {
    fastgate_base::env::is_strict_tool_name(name)
        || matches!(
            name,
            "GOROOT"
                | "ALLOWED_PASS"
                | "DECLARED_VAR"
                | "FASTGATE_LEASE"
                | "FASTGATE_LEASE_THREADS"
                | "FASTGATE_LEASE_MEMORY"
                | "FASTGATE_LEASE_SLOTS"
                | "FASTGATE_LEASE_CASE"
                | "FASTGATE_RUN_DIR"
                | "FASTGATE_JUNIT"
        )
}

fn is_allowed_rust_case(name: &str) -> bool {
    is_allowed_base(name)
        || matches!(
            name,
            "LD_LIBRARY_PATH"
                | "CARGO_MANIFEST_DIR"
                | "CARGO_PKG_NAME"
                | "CARGO_PKG_VERSION"
                | "RUST_TEST_NOCAPTURE"
        )
        || name.starts_with("CARGO_BIN_EXE_")
}

fn is_allowed_rust_doctest(name: &str) -> bool {
    // `cargo test --doc` runs through rustup and cargo, which synthesize package metadata,
    // rustup's recursion counter, and cargo's probed TLS certificate paths for the doctest child.
    // fastgate starts Cargo with the version managers' installs turned off, and Cargo passes them
    // on; their values are checked apart.
    is_allowed_rust_case(name)
        || fastgate_base::env::ASK_ONLY
            .iter()
            .any(|(set, _)| *set == name)
        || name.starts_with("CARGO_")
        || matches!(
            name,
            "RUST_RECURSION_COUNT" | "SSL_CERT_DIR" | "SSL_CERT_FILE"
        )
}

/// A recipe also learns whose computer it runs on and the shell's locale.
fn is_allowed_recipe(name: &str) -> bool {
    is_allowed_base(name)
        || matches!(name, "USER" | "LOGNAME" | "LANG" | "TZ")
        || name.starts_with("LC_")
}

fn assert_clean_env(label: &str, seen: &BTreeMap<String, String>, allowed: impl Fn(&str) -> bool) {
    assert_eq!(
        seen.get("ALLOWED_PASS").map(String::as_str),
        Some("pass-val"),
        "{label}: ALLOWED_PASS missing from {seen:?}"
    );
    assert_eq!(
        seen.get("DECLARED_VAR").map(String::as_str),
        Some("from-config"),
        "{label}: DECLARED_VAR missing from {seen:?}"
    );
    if !allowed("USER") {
        assert_eq!(
            seen.get("LC_ALL").map(String::as_str),
            fastgate_base::env::fixed_locale(),
            "{label}: LC_ALL mismatch in {seen:?}"
        );
    }
    assert!(seen.contains_key("PATH"), "{label}: PATH missing");
    assert!(seen.contains_key("HOME"), "{label}: HOME missing");
    for forbidden in [
        "FASTGATE_DISPLAY_TERM",
        "TERM",
        "COLORTERM",
        "SHLVL",
        "PWD",
        "OLDPWD",
        "_",
        "INVOCATION_ID",
        "my-mode",
        "BASH_FUNC_helper%%",
        "AMBIENT_EXTRA",
        "DISPLAY",
    ] {
        assert!(
            !seen.contains_key(forbidden),
            "{label}: forbidden variable {forbidden} leaked: {seen:?}"
        );
    }
    if let Some(ld) = seen.get("LD_LIBRARY_PATH") {
        assert!(
            !ld.contains("/ambient-ld"),
            "{label}: ambient LD_LIBRARY_PATH leaked: {ld}"
        );
    }
    if let Some(ssl) = seen.get("SSL_CERT_FILE") {
        assert_ne!(
            ssl, "/ambient-ssl",
            "{label}: ambient SSL_CERT_FILE leaked: {ssl}"
        );
    }
    let unexpected: Vec<&String> = seen.keys().filter(|key| !allowed(key)).collect();
    assert!(
        unexpected.is_empty(),
        "{label}: unexpected environment names {unexpected:?} (full env keys: {:?})",
        seen.keys().collect::<Vec<_>>()
    );
}

/// `variables.keep` can name the loader's path, which fastgate adds to itself. It then reaches the
/// test and stays in the pass key.
#[test]
fn strict_mode_passes_a_declared_loader_path() {
    let loader_path = |project: &Project| project.seen("LD_LIBRARY_PATH").unwrap_or_default();
    let checks = "checks: { variables: { mode: strict, keep: [LD_LIBRARY_PATH] } }\n";
    let project = Project::new(checks, &app(""), PROBE);
    let run = |path| project.run_target(UNIT, &[], &[("LD_LIBRARY_PATH", path)]);

    let (exit, first) = run("/declared-one");
    assert_eq!(exit, 0, "{first}");
    let ld = loader_path(&project);
    assert!(ld.contains("/declared-one"), "{ld}");

    let (exit, second) = run("/declared-two");
    assert_eq!(exit, 0, "{second}");
    assert_eq!(project.count(), 2, "{second}");
    assert!(second["targets"][0]["reused"].is_null(), "{second}");
    assert_eq!(
        second["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["LD_LIBRARY_PATH"]),
        "{second}"
    );
    let ld = loader_path(&project);
    assert!(ld.contains("/declared-two"), "{ld}");
}

#[test]
fn strict_mode_exact_environment_matches_allowed_set_for_every_launch_kind() {
    let doctest = r#"/// ```
/// let mut raw = String::new();
/// for (k, v) in std::env::vars() {
///     raw.push_str(&format!("{k}={v}\0"));
/// }
/// std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/env-doctest"), raw).unwrap();
/// ```
pub fn f() {}
"#;
    let dump = dump();
    let app = format!(
        r#"language: rust
paths: ['**']
lint: false
format: false
typecheck: false
test:
  unit: {{ case-limit: 60s, env: {{ DECLARED_VAR: from-config }} }}
custom:
  cmd:
    type: test
    run: [/usr/bin/python3, -I, -c, "{dump}", .git/env-cmd]
    reads: []
    env: {{ DECLARED_VAR: from-config }}
  files:
    type: test
    each: ['specs/*.spec']
    run: [/usr/bin/python3, -I, -c, "{dump}", .git/env-per-file, '{{file}}']
    reads: []
    env: {{ DECLARED_VAR: from-config }}
"#
    );
    let project = Project::new(STRICT, &app, &format!("{doctest}{PROBE}"));
    let root = project.sample.dir.path();
    write(root, "specs/one.spec", "spec\n");
    crate::common::git(root, &["add", "specs/one.spec"]);

    let out = project.invoke(&["run", "--json", UNIT, "app.cmd", "app.files"], &AMBIENT);
    let (report, exit) = document(&out);
    assert_eq!(exit, 0, "{report}");
    let diagnostics = report["diagnostics"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        !diagnostics.iter().any(|d| d["code"] == "FG2023"
            || d["cause"]
                .as_str()
                .is_some_and(|c| c.contains("FASTGATE_DISPLAY_TERM"))),
        "FASTGATE_DISPLAY_TERM raised an unknown-variable warning: {diagnostics:?}"
    );

    let git_dir = project.sample.dir.path().join(".git");
    assert_clean_env(
        "native case",
        &env_dump(&git_dir.join("env")),
        is_allowed_rust_case,
    );
    let doctest = env_dump(&git_dir.join("env-doctest"));
    assert_clean_env("doctest", &doctest, is_allowed_rust_doctest);
    for (name, value) in fastgate_base::env::ASK_ONLY {
        let seen = doctest.get(name).map(String::as_str);
        assert_eq!(
            seen,
            Some(value),
            "doctest: {name} is fastgate's, whatever the shell says"
        );
    }
    assert_clean_env(
        "command",
        &env_dump(&git_dir.join("env-cmd")),
        is_allowed_base,
    );
    assert_clean_env(
        "per-file launch",
        &env_dump(&git_dir.join("env-per-file")),
        is_allowed_base,
    );
}

#[test]
fn strict_mode_hands_a_recipe_its_allowed_set_alone() {
    let recipe = format!(
        "run: [/usr/bin/python3, -I, -c, \"{}\", made/env]\n\
         env: {{ DECLARED_VAR: from-config }}\nreads: []\nwrites: [made/env]\n",
        dump()
    );
    let app =
        "paths: ['**']\ncustom:\n  cmd: { type: test, run: [cat, made/env], recipes: [prep] }\n";
    let config = [
        ("fastgate.yaml", STRICT),
        ("recipes/prep.yaml", &recipe),
        ("boundaries/app.yaml", app),
    ];
    let project = Project::of(&config, "");
    let root = project.sample.dir.path();
    std::fs::create_dir(root.join("made")).expect("the recipe's folder");
    write(root, ".gitignore", "/target\n/made/\n");
    let (report, exit) = document(&project.invoke(&["run", "--json", "app.cmd"], &AMBIENT));
    assert_eq!(exit, 0, "{report}");
    let seen = env_dump(&root.join("made/env"));
    assert_clean_env("recipe", &seen, is_allowed_recipe);
}

#[test]
fn strict_mode_executes_program_whose_path_contains_equals_sign() {
    let dump = format!("#!/usr/bin/python3 -I\n{DUMP}\n");
    let app = r#"paths: ['**']
custom:
  eqprog:
    type: test
    run: [./run=check, .git/env-eqprog]
    reads: []
    env: { DECLARED_VAR: from-config }
"#;
    let project = Project::new(STRICT, app, "");
    let program = project.sample.dir.path().join("run=check");
    write_script(&program, &dump);

    let out = project.invoke(&["run", "--json", "app.eqprog"], &AMBIENT);
    let (report, exit) = document(&out);
    assert_eq!(exit, 0, "{report}");

    let seen = env_dump(&project.sample.dir.path().join(".git/env-eqprog"));
    assert_clean_env("program with = in path", &seen, is_allowed_base);
}
