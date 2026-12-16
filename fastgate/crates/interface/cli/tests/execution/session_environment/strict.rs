//! Strict mode proof tests: loader path isolation, non-identifier removal, `pass-env`
//! precedence in both modes, and exact environment sets across all five launch kinds.

use super::reuse::{PROBE, Project, RUST_TARGET, env_dump};
use crate::common::{document, write, write_script};
use std::collections::BTreeMap;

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
            "CARGO_CRATE_NAME"
                | "CARGO_PRIMARY_PACKAGE"
                | "CARGO_TARGET_TMPDIR"
                | "RUST_RECURSION_COUNT"
                | "SSL_CERT_DIR"
                | "SSL_CERT_FILE"
        )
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
    assert_eq!(
        seen.get("LC_ALL").map(String::as_str),
        fastgate_base::env::fixed_locale(),
        "{label}: LC_ALL mismatch in {seen:?}"
    );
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
        "USER",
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

#[test]
fn strict_mode_does_not_leak_ambient_loader_path_and_passes_declared_one() {
    let config = format!("[cache]\nenv-mode = 'strict'\n\n{RUST_TARGET}");
    let project = Project::new(&config, PROBE);
    let loader_path = |project: &Project| project.seen("LD_LIBRARY_PATH").unwrap_or_default();

    let (exit, first) = project.run_target("rust", &[], &[("LD_LIBRARY_PATH", "/ambient-one")]);
    assert_eq!(exit, 0, "{first}");
    let ld = loader_path(&project);
    assert!(!ld.contains("/ambient-one"), "first run: {ld}");

    project.assert_reuses_origin(
        "rust",
        &[("LD_LIBRARY_PATH", "/ambient-two")],
        first["run_id"].as_str().unwrap(),
    );

    let ld = loader_path(&project);
    assert!(!ld.contains("/ambient-two"), "reused run: {ld}");

    // A fresh run with /ambient-two must agree with the reused pass and still pass.
    let (exit, fresh) = project.run_target(
        "rust",
        &["--no-cache"],
        &[("LD_LIBRARY_PATH", "/ambient-two")],
    );
    assert_eq!(exit, 0, "{fresh}");
    let ld = loader_path(&project);
    assert!(!ld.contains("/ambient-two"), "fresh run: {ld}");

    // When pass-env names LD_LIBRARY_PATH, it reaches the test and stays in the pass key.
    let pass_config =
        format!("[cache]\nenv-mode = 'strict'\npass-env = ['LD_LIBRARY_PATH']\n\n{RUST_TARGET}");
    let pass_project = Project::new(&pass_config, PROBE);

    let (exit, first) =
        pass_project.run_target("rust", &[], &[("LD_LIBRARY_PATH", "/declared-one")]);
    assert_eq!(exit, 0, "{first}");
    let ld = loader_path(&pass_project);
    assert!(ld.contains("/declared-one"), "{ld}");

    let before = pass_project.count();
    let (exit, second) =
        pass_project.run_target("rust", &[], &[("LD_LIBRARY_PATH", "/declared-two")]);
    assert_eq!(exit, 0, "{second}");
    assert_eq!(pass_project.count(), before + 1, "{second}");
    assert!(second["targets"][0]["reused"].is_null(), "{second}");
    assert_eq!(
        second["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["LD_LIBRARY_PATH"]),
        "{second}"
    );
    let ld = loader_path(&pass_project);
    assert!(ld.contains("/declared-two"), "{ld}");
}

#[test]
fn strict_mode_isolated_starts_strip_non_identifier_names_and_display_term() {
    let doctest = r#"/// ```
/// let mut raw = String::new();
/// for (k, v) in std::env::vars() {
///     raw.push_str(&format!("{k}={v}\0"));
/// }
/// std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/doctest-env"), raw).unwrap();
/// assert_ne!(std::env::var("my-mode").as_deref(), Ok("two"));
/// assert!(std::env::var_os("my-mode").is_none(), "my-mode leaked");
/// assert!(std::env::var_os("BASH_FUNC_helper%%").is_none(), "BASH_FUNC leaked");
/// assert!(std::env::var_os("FASTGATE_DISPLAY_TERM").is_none(), "display term leaked");
/// ```
pub fn f() {}
"#;
    let config = "[cache]\nenv-mode = 'strict'\n\n[target.rust]\nrunner = 'rust'\nbudget = '60s'\ncache-inputs = 'declared'\n";
    let project = Project::new(config, &format!("{doctest}{PROBE}"));

    let (exit, first) = project.run_target(
        "rust",
        &[],
        &[
            ("my-mode", "one"),
            ("BASH_FUNC_helper%%", "() { echo x; }"),
            ("TERM", "xterm-256color"),
            ("COLORTERM", "truecolor"),
            ("AMBIENT", "one"),
        ],
    );
    assert_eq!(exit, 0, "{first}");

    project.assert_reuses_origin(
        "rust",
        &[
            ("my-mode", "two"),
            ("BASH_FUNC_helper%%", "() { echo y; }"),
            ("TERM", "dumb"),
            ("COLORTERM", ""),
            ("AMBIENT", "two"),
        ],
        first["run_id"].as_str().unwrap(),
    );

    // A fresh run with my-mode=two must agree with the reused pass and still pass.
    let (exit, fresh) = project.run_target(
        "rust",
        &["--no-cache"],
        &[
            ("my-mode", "two"),
            ("BASH_FUNC_helper%%", "() { echo y; }"),
            ("TERM", "dumb"),
            ("COLORTERM", ""),
            ("AMBIENT", "two"),
        ],
    );
    assert_eq!(exit, 0, "{fresh}");
    let seen = env_dump(&project.sample.dir.path().join(".git/doctest-env"));
    assert!(!seen.contains_key("my-mode"), "{seen:?}");
    assert!(!seen.contains_key("BASH_FUNC_helper%%"), "{seen:?}");
    assert!(!seen.contains_key("FASTGATE_DISPLAY_TERM"), "{seen:?}");
    assert!(!seen.contains_key("SHLVL"), "{seen:?}");
    assert!(!seen.contains_key("PWD"), "{seen:?}");
    assert!(!seen.contains_key("OLDPWD"), "{seen:?}");
    assert!(!seen.contains_key("_"), "{seen:?}");
    assert!(!seen.contains_key("INVOCATION_ID"), "{seen:?}");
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
    let dump_py = "import os, pathlib, sys; pathlib.Path(sys.argv[1]).write_text(chr(0).join(f'{k}={v}' for k, v in sorted(os.environ.items())))";
    let config = format!(
        r#"[cache]
env-mode = "strict"
pass-env = ["ALLOWED_PASS"]

[step.prep]
command = ["/usr/bin/python3", "-I", "-c", "{dump_py}", ".git/env-step"]
env = {{ DECLARED_VAR = "from-config" }}
inputs = ["specs/one.spec"]

[target.rust]
runner = "rust"
budget = "60s"
cache-inputs = "declared"
env = {{ DECLARED_VAR = "from-config" }}

[target.cmd]
runner = "command"
needs = ["prep"]
command = ["/usr/bin/python3", "-I", "-c", "{dump_py}", ".git/env-cmd"]
env = {{ DECLARED_VAR = "from-config" }}

[target.files]
runner = "command"
per-file = {{ files = ["specs/*.spec"], command = ["/usr/bin/python3", "-I", "-c", "{dump_py}", ".git/env-per-file", "{{file}}"] }}
env = {{ DECLARED_VAR = "from-config" }}
"#
    );
    let project = Project::new(&config, &format!("{doctest}{PROBE}"));
    let root = project.sample.dir.path();
    write(root, "specs/one.spec", "spec\n");
    crate::common::git(root, &["add", "specs/one.spec"]);

    let ambient = [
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

    let out = project.invoke(&["run", "--json", "rust", "cmd", "files"], &ambient);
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
        "command target",
        &env_dump(&git_dir.join("env-cmd")),
        is_allowed_base,
    );
    assert_clean_env(
        "prepare step",
        &env_dump(&git_dir.join("env-step")),
        is_allowed_base,
    );
    assert_clean_env(
        "per-file launch",
        &env_dump(&git_dir.join("env-per-file")),
        is_allowed_base,
    );
}

#[test]
fn strict_mode_executes_program_whose_path_contains_equals_sign() {
    let dump = "#!/usr/bin/python3 -I\n\
import os, pathlib, sys\n\
pathlib.Path(sys.argv[1]).write_text(chr(0).join(f'{k}={v}' for k, v in sorted(os.environ.items())))\n";
    let config = r#"[cache]
env-mode = "strict"
pass-env = ["ALLOWED_PASS"]

[target.eqprog]
runner = "command"
command = ["./run=check", ".git/env-eqprog"]
env = { DECLARED_VAR = "from-config" }
"#;
    let project = Project::new(config, "");
    let program = project.sample.dir.path().join("run=check");
    write_script(&program, dump);

    let ambient = [
        ("ALLOWED_PASS", "pass-val"),
        ("AMBIENT_EXTRA", "should-not-leak"),
        ("USER", "alice"),
        ("DISPLAY", ":99"),
        ("TERM", "xterm-256color"),
        ("COLORTERM", "truecolor"),
        ("LD_LIBRARY_PATH", "/ambient-ld"),
        ("my-mode", "bad-non-ident"),
        ("BASH_FUNC_helper%%", "() { echo bad; }"),
    ];
    let out = project.invoke(&["run", "--json", "eqprog"], &ambient);
    let (report, exit) = document(&out);
    assert_eq!(exit, 0, "{report}");

    let seen = env_dump(&project.sample.dir.path().join(".git/env-eqprog"));
    assert_clean_env("program with = in path", &seen, is_allowed_base);
}
