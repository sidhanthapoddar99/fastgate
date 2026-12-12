//! Strict mode proof tests: loader path isolation, non-identifier removal, `pass-env`
//! precedence in both modes, and exact environment sets across all five launch kinds.

use super::reuse::{Project, RUST_TARGET};
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

fn parse_env_dump(path: &Path) -> BTreeMap<String, String> {
    let raw = fs::read_to_string(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    let mut map = BTreeMap::new();
    for entry in raw.split('\0').filter(|s| !s.is_empty()) {
        let (key, value) = entry
            .split_once('=')
            .unwrap_or_else(|| panic!("invalid env record {entry:?}"));
        map.insert(key.to_owned(), value.to_owned());
    }
    map
}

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
    is_allowed_rust_case(name)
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
    let source = r#"#[test]
fn check_loader_path() {
    use std::io::Write;
    let count = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(count).unwrap();
    file.write_all(b"ran\n").unwrap();
    let ld = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/seen-ld"), &ld).unwrap();
    assert!(!ld.contains("/ambient-two"), "ambient loader path leaked: {ld}");
}
"#;
    let config = format!("[cache]\nenv-mode = 'strict'\n\n{RUST_TARGET}");
    let project = Project::new(&config, source);
    let read_ld = || fs::read_to_string(project.sample.dir.path().join(".git/seen-ld")).unwrap();

    let (exit, first) = project.run_target("rust", &[], &[("LD_LIBRARY_PATH", "/ambient-one")]);
    assert_eq!(exit, 0, "{first}");
    assert!(
        !read_ld().contains("/ambient-one"),
        "ambient loader path leaked into first run: {}",
        read_ld()
    );

    project.assert_reuses_origin(
        "rust",
        &[("LD_LIBRARY_PATH", "/ambient-two")],
        first["run_id"].as_str().unwrap(),
    );

    // A fresh run with /ambient-two must agree with the reused pass and still pass.
    let (exit, fresh) = project.run_target(
        "rust",
        &["--no-cache"],
        &[("LD_LIBRARY_PATH", "/ambient-two")],
    );
    assert_eq!(exit, 0, "{fresh}");
    assert!(
        !read_ld().contains("/ambient-two"),
        "ambient loader path leaked into fresh run: {}",
        read_ld()
    );

    // When pass-env names LD_LIBRARY_PATH, it reaches the test and stays in the pass key.
    let pass_source = r#"#[test]
fn record_loader_path() {
    use std::io::Write;
    let count = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(count).unwrap();
    file.write_all(b"ran\n").unwrap();
    let ld = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/seen-ld"), &ld).unwrap();
}
"#;
    let pass_config =
        format!("[cache]\nenv-mode = 'strict'\npass-env = ['LD_LIBRARY_PATH']\n\n{RUST_TARGET}");
    let pass_project = Project::new(&pass_config, pass_source);
    let read_pass_ld =
        || fs::read_to_string(pass_project.sample.dir.path().join(".git/seen-ld")).unwrap();

    let (exit, first) =
        pass_project.run_target("rust", &[], &[("LD_LIBRARY_PATH", "/declared-one")]);
    assert_eq!(exit, 0, "{first}");
    assert!(
        read_pass_ld().contains("/declared-one"),
        "declared loader path missing: {}",
        read_pass_ld()
    );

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
    assert!(
        read_pass_ld().contains("/declared-two"),
        "updated loader path missing: {}",
        read_pass_ld()
    );
}

#[test]
fn strict_mode_isolated_starts_strip_non_identifier_names_and_display_term() {
    let source = r#"/// ```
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

#[test]
fn unit_case() {
    use std::io::Write;
    let count = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(count).unwrap();
    file.write_all(b"ran\n").unwrap();
}
"#;
    let config = "[cache]\nenv-mode = 'strict'\n\n[target.rust]\nrunner = 'rust'\nbudget = '60s'\ncache-inputs = 'declared'\n";
    let project = Project::new(config, source);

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
    let seen = parse_env_dump(&project.sample.dir.path().join(".git/doctest-env"));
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
    let source = r#"/// ```
/// let mut raw = String::new();
/// for (k, v) in std::env::vars() {
///     raw.push_str(&format!("{k}={v}\0"));
/// }
/// std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/env-doctest"), raw).unwrap();
/// ```
pub fn f() {}

#[test]
fn dump_native_case_env() {
    let mut raw = String::new();
    for (k, v) in std::env::vars() {
        raw.push_str(&format!("{k}={v}\0"));
    }
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/env-native"), raw).unwrap();
}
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
    let project = Project::new(&config, source);
    let specs = project.sample.dir.path().join("specs");
    fs::create_dir_all(&specs).unwrap();
    fs::write(specs.join("one.spec"), "spec\n").unwrap();
    crate::common::git(project.sample.dir.path(), &["add", "specs/one.spec"]);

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
    ];

    let out = project.invoke(&["run", "--json", "rust", "cmd", "files"], &ambient);
    let exit = crate::common::code(&out);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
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
        &parse_env_dump(&git_dir.join("env-native")),
        is_allowed_rust_case,
    );
    assert_clean_env(
        "doctest",
        &parse_env_dump(&git_dir.join("env-doctest")),
        is_allowed_rust_doctest,
    );
    assert_clean_env(
        "command target",
        &parse_env_dump(&git_dir.join("env-cmd")),
        is_allowed_base,
    );
    assert_clean_env(
        "prepare step",
        &parse_env_dump(&git_dir.join("env-step")),
        is_allowed_base,
    );
    assert_clean_env(
        "per-file launch",
        &parse_env_dump(&git_dir.join("env-per-file")),
        is_allowed_base,
    );
}

#[test]
fn strict_mode_executes_program_whose_path_contains_equals_sign() {
    use std::os::unix::fs::PermissionsExt;

    let script = "#!/usr/bin/python3 -I\n\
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
    fs::write(&program, script).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700)).unwrap();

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
    let exit = crate::common::code(&out);
    let report: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(exit, 0, "{report}");

    let seen = parse_env_dump(&project.sample.dir.path().join(".git/env-eqprog"));
    assert_clean_env("program with = in path", &seen, is_allowed_base);
}
