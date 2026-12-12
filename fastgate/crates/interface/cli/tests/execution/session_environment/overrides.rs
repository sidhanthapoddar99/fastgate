//! Display colour hints, target locale precedence, and `pass-env` overrides in inherit mode.

use super::reuse::{Project, RUST_TARGET};
use crate::common::{code, stdout};
use serde_json::Value;
use std::fs;

#[test]
fn display_term_never_reaches_tests_and_different_terminals_share_one_key() {
    let source = r#"#[test]
fn inspect_display_vars() {
    use std::io::Write;
    let count = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(count).unwrap();
    file.write_all(b"ran\n").unwrap();
    let out = format!(
        "TERM={}\nCOLORTERM={}\nFASTGATE_DISPLAY_TERM={}\n",
        std::env::var("TERM").unwrap_or_else(|_| "<unset>".into()),
        std::env::var("COLORTERM").unwrap_or_else(|_| "<unset>".into()),
        std::env::var("FASTGATE_DISPLAY_TERM").unwrap_or_else(|_| "<unset>".into()),
    );
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/display"), out).unwrap();
}
"#;
    let project = Project::new(RUST_TARGET, source);
    let (exit, first) = project.run_target(
        "rust",
        &[],
        &[("TERM", "xterm-256color"), ("COLORTERM", "truecolor")],
    );
    assert_eq!(exit, 0, "{first}");
    assert_eq!(project.count(), 1, "{first}");
    let observed = fs::read_to_string(project.sample.dir.path().join(".git/display")).unwrap();
    assert_eq!(
        observed, "TERM=<unset>\nCOLORTERM=<unset>\nFASTGATE_DISPLAY_TERM=<unset>\n",
        "{observed}"
    );

    // A second terminal with different TERM and COLORTERM values reuses the exact same pass.
    project.assert_reuses_origin(
        "rust",
        &[("TERM", "dumb"), ("COLORTERM", "")],
        first["run_id"].as_str().unwrap(),
    );

    // Even when forced fresh, the second terminal's test process still sees all three unset.
    let (exit, fresh) = project.run_target(
        "rust",
        &["--no-cache"],
        &[("TERM", "screen-256color"), ("COLORTERM", "24bit")],
    );
    assert_eq!(exit, 0, "{fresh}");
    let observed = fs::read_to_string(project.sample.dir.path().join(".git/display")).unwrap();
    assert_eq!(
        observed, "TERM=<unset>\nCOLORTERM=<unset>\nFASTGATE_DISPLAY_TERM=<unset>\n",
        "{observed}"
    );
}

#[test]
fn target_lang_drops_fixed_lc_all_in_process_and_key() {
    let source = r#"#[test]
fn inspect_locale() {
    use std::io::Write;
    let count = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(count).unwrap();
    file.write_all(b"ran\n").unwrap();
    let out = format!(
        "LANG={}\nLC_ALL={}\n",
        std::env::var("LANG").unwrap_or_else(|_| "<unset>".into()),
        std::env::var("LC_ALL").unwrap_or_else(|_| "<unset>".into()),
    );
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/locale"), out).unwrap();
}
"#;
    let config = format!("{RUST_TARGET}env = {{ LANG = 'fr_FR.UTF-8' }}\n");
    let project = Project::new(&config, source);
    let read_locale = || fs::read_to_string(project.sample.dir.path().join(".git/locale")).unwrap();

    let (exit, first) = project.run_target(
        "rust",
        &[],
        &[("LANG", "en_US.UTF-8"), ("LC_ALL", "en_US.UTF-8")],
    );
    assert_eq!(exit, 0, "{first}");
    assert_eq!(project.count(), 1, "{first}");
    assert_eq!(read_locale(), "LANG=fr_FR.UTF-8\nLC_ALL=<unset>\n");

    // Different inherited locale still reuses the target's pass.
    project.assert_reuses_origin(
        "rust",
        &[("LANG", "C"), ("LC_ALL", "C")],
        first["run_id"].as_str().unwrap(),
    );

    // Changing the target's own LANG misses and names LANG (not LC_ALL).
    let updated = format!("{RUST_TARGET}env = {{ LANG = 'de_DE.UTF-8' }}\n");
    fs::write(project.sample.dir.path().join("fastgate.toml"), updated).unwrap();
    let before = project.count();
    let (exit, second) = project.run_target("rust", &[], &[("LANG", "C"), ("LC_ALL", "C")]);
    assert_eq!(exit, 0, "{second}");
    assert_eq!(project.count(), before + 1, "{second}");
    assert_eq!(read_locale(), "LANG=de_DE.UTF-8\nLC_ALL=<unset>\n");
    assert_eq!(
        second["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["LANG"]),
        "{second}"
    );

    // Strict mode also drops fixed LC_ALL when the target sets LANG.
    let strict_config =
        format!("[cache]\nenv-mode = 'strict'\n\n{RUST_TARGET}env = {{ LANG = 'es_ES.UTF-8' }}\n");
    fs::write(
        project.sample.dir.path().join("fastgate.toml"),
        strict_config,
    )
    .unwrap();
    let (exit, strict_run) = project.run_target("rust", &["--no-cache"], &[("LC_ALL", "C")]);
    assert_eq!(exit, 0, "{strict_run}");
    assert_eq!(read_locale(), "LANG=es_ES.UTF-8\nLC_ALL=<unset>\n");
}

#[test]
fn pass_env_keeps_builtin_names_in_inherit_mode_and_in_key() {
    let source = r#"#[test]
fn inspect_passed_builtin() {
    use std::io::Write;
    let count = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(count).unwrap();
    file.write_all(b"ran\n").unwrap();
    let out = format!(
        "SSH_AUTH_SOCK={}\nDISPLAY={}\nTERM={}\n",
        std::env::var("SSH_AUTH_SOCK").unwrap_or_else(|_| "<unset>".into()),
        std::env::var("DISPLAY").unwrap_or_else(|_| "<unset>".into()),
        std::env::var("TERM").unwrap_or_else(|_| "<unset>".into()),
    );
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/passed"), out).unwrap();
}
"#;
    let config = format!("[cache]\npass-env = ['SSH_AUTH_SOCK', 'DISPLAY']\n\n{RUST_TARGET}");
    let project = Project::new(&config, source);
    let read_passed = || fs::read_to_string(project.sample.dir.path().join(".git/passed")).unwrap();

    let (exit, first) = project.run_target(
        "rust",
        &[],
        &[
            ("SSH_AUTH_SOCK", "/tmp/agent-1"),
            ("DISPLAY", ":1"),
            ("TERM", "xterm-one"),
        ],
    );
    assert_eq!(exit, 0, "{first}");
    assert_eq!(project.count(), 1, "{first}");
    assert_eq!(
        read_passed(),
        "SSH_AUTH_SOCK=/tmp/agent-1\nDISPLAY=:1\nTERM=<unset>\n"
    );

    // Changing a non-passed noise variable (TERM) still reuses.
    project.assert_reuses_origin(
        "rust",
        &[
            ("SSH_AUTH_SOCK", "/tmp/agent-1"),
            ("DISPLAY", ":1"),
            ("TERM", "xterm-two"),
        ],
        first["run_id"].as_str().unwrap(),
    );

    // Changing a passed built-in variable misses, reaches the child, and names it.
    let before = project.count();
    let (exit, changed) = project.run_target(
        "rust",
        &[],
        &[
            ("SSH_AUTH_SOCK", "/tmp/agent-2"),
            ("DISPLAY", ":1"),
            ("TERM", "xterm-two"),
        ],
    );
    assert_eq!(exit, 0, "{changed}");
    assert_eq!(project.count(), before + 1, "{changed}");
    assert!(changed["targets"][0]["reused"].is_null(), "{changed}");
    assert_eq!(
        read_passed(),
        "SSH_AUTH_SOCK=/tmp/agent-2\nDISPLAY=:1\nTERM=<unset>\n"
    );
    assert_eq!(
        changed["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["SSH_AUTH_SOCK"]),
        "{changed}"
    );
}

#[test]
fn overlapping_pass_env_and_strip_session_env_is_a_config_error() {
    let config = format!(
        "[cache]\npass-env = ['PROJECT_SESSION']\nstrip-session-env = ['PROJECT_SESSION']\n\n{RUST_TARGET}"
    );
    let project = Project::new(&config, "#[test]\nfn ok() {}\n");
    let out = project.invoke(&["check", "--json"], &[]);
    assert_eq!(code(&out), 2, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let causes: Vec<&str> = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|d| d["cause"].as_str())
        .collect();
    assert!(
        causes.iter().any(|cause| {
            cause.contains("PROJECT_SESSION")
                && cause.contains("cache.pass-env")
                && cause.contains("cache.strip-session-env")
        }),
        "expected overlap error naming both keys: {doc}"
    );
}

#[test]
fn pass_env_wins_over_builtin_and_locale_names_in_both_modes() {
    let source = r#"#[test]
fn inspect_passed() {
    use std::io::Write;
    let count = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(count).unwrap();
    file.write_all(b"ran\n").unwrap();
    let out = format!(
        "DISPLAY={}\nLANG={}\nLC_ALL={}\nCLAUDECODE={}\n",
        std::env::var("DISPLAY").unwrap_or_else(|_| "<unset>".into()),
        std::env::var("LANG").unwrap_or_else(|_| "<unset>".into()),
        std::env::var("LC_ALL").unwrap_or_else(|_| "<unset>".into()),
        std::env::var("CLAUDECODE").unwrap_or_else(|_| "<unset>".into()),
    );
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/passed"), out).unwrap();
}
"#;
    for mode in ["inherit", "strict"] {
        let config = format!(
            "[cache]\nenv-mode = '{mode}'\npass-env = ['DISPLAY', 'LANG']\n\n{RUST_TARGET}"
        );
        let project = Project::new(&config, source);
        let read_passed =
            || fs::read_to_string(project.sample.dir.path().join(".git/passed")).unwrap();

        let (exit, first) = project.run_target(
            "rust",
            &[],
            &[
                ("DISPLAY", ":7"),
                ("LANG", "fr_FR.UTF-8"),
                ("LC_ALL", "en_US.UTF-8"),
                ("CLAUDECODE", "1"),
            ],
        );
        assert_eq!(exit, 0, "{mode}: {first}");
        assert_eq!(
            read_passed(),
            "DISPLAY=:7\nLANG=fr_FR.UTF-8\nLC_ALL=<unset>\nCLAUDECODE=<unset>\n",
            "{mode}"
        );

        let before = project.count();
        let (exit, second) = project.run_target(
            "rust",
            &[],
            &[
                ("DISPLAY", ":8"),
                ("LANG", "fr_FR.UTF-8"),
                ("LC_ALL", "C"),
                ("CLAUDECODE", "2"),
            ],
        );
        assert_eq!(exit, 0, "{mode}: {second}");
        assert_eq!(project.count(), before + 1, "{mode}: {second}");
        assert!(second["targets"][0]["reused"].is_null(), "{mode}: {second}");
        assert_eq!(
            second["targets"][0]["cache"]["changed_environment"],
            serde_json::json!(["DISPLAY"]),
            "{mode}: {second}"
        );
        assert_eq!(
            read_passed(),
            "DISPLAY=:8\nLANG=fr_FR.UTF-8\nLC_ALL=<unset>\nCLAUDECODE=<unset>\n",
            "{mode}"
        );

        let before = project.count();
        let (exit, third) = project.run_target(
            "rust",
            &[],
            &[
                ("DISPLAY", ":8"),
                ("LANG", "de_DE.UTF-8"),
                ("LC_ALL", "C"),
                ("CLAUDECODE", "3"),
            ],
        );
        assert_eq!(exit, 0, "{mode}: {third}");
        assert_eq!(project.count(), before + 1, "{mode}: {third}");
        assert!(third["targets"][0]["reused"].is_null(), "{mode}: {third}");
        assert_eq!(
            third["targets"][0]["cache"]["changed_environment"],
            serde_json::json!(["LANG"]),
            "{mode}: {third}"
        );
        assert_eq!(
            read_passed(),
            "DISPLAY=:8\nLANG=de_DE.UTF-8\nLC_ALL=<unset>\nCLAUDECODE=<unset>\n",
            "{mode}"
        );
    }
}

#[test]
fn pass_env_refuses_names_omitted_from_the_pass_key() {
    let source = "#[test]\nfn check_oldpwd() { assert_ne!(std::env::var(\"OLDPWD\").as_deref(), Ok(\"/two\")); }\n";
    for mode in ["inherit", "strict"] {
        for forbidden in [
            "OLDPWD",
            "_",
            "PWD",
            "SHLVL",
            "INVOCATION_ID",
            "FASTGATE_LEASE_SLOTS",
            "FASTGATE_JUNIT",
            "FG_TEMP_CONTROL",
            "TMPDIR",
            "CARGO_BUILD_JOBS",
            "RUST_TEST_THREADS",
        ] {
            let config = format!(
                "[cache]\nenv-mode = '{mode}'\npass-env = ['{forbidden}']\n\n{RUST_TARGET}"
            );
            let project = Project::new(&config, source);
            let out = project.invoke(&["check", "--json"], &[(forbidden, "/one")]);
            assert_eq!(code(&out), 2, "{mode} {forbidden}: {}", stdout(&out));
            let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
            let diags = doc["diagnostics"].as_array().unwrap();
            assert!(
                diags
                    .iter()
                    .any(|d| d["code"] == fastgate_diag::codes::config::BAD_VALUE.id),
                "{mode} {forbidden}: expected {} in {doc}",
                fastgate_diag::codes::config::BAD_VALUE.id
            );
        }
        // `fastgate run` also refuses `pass-env = ['OLDPWD']` up front instead of storing a false pass.
        let config =
            format!("[cache]\nenv-mode = '{mode}'\npass-env = ['OLDPWD']\n\n{RUST_TARGET}");
        let project = Project::new(&config, source);
        let (exit, report) = project.run_target("rust", &[], &[("OLDPWD", "/one")]);
        assert_eq!(exit, 2, "{mode}: {report}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| d["code"] == fastgate_diag::codes::config::BAD_VALUE.id),
            "{mode}: {report}"
        );
    }
}

#[test]
fn pass_env_lc_all_wins_over_target_lang_drop() {
    let source = r#"#[test]
fn inspect_locale() {
    use std::io::Write;
    let count = concat!(env!("CARGO_MANIFEST_DIR"), "/.git/executions");
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(count).unwrap();
    file.write_all(b"ran\n").unwrap();
    let out = format!(
        "LC_ALL={}\nLANG={}\n",
        std::env::var("LC_ALL").unwrap_or_else(|_| "<unset>".into()),
        std::env::var("LANG").unwrap_or_else(|_| "<unset>".into()),
    );
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/.git/locale"), out).unwrap();
}
"#;
    for mode in ["inherit", "strict"] {
        let config = format!(
            "[cache]\nenv-mode = '{mode}'\npass-env = ['LC_ALL']\n\n{RUST_TARGET}env = {{ LANG = 'de_DE.UTF-8' }}\n"
        );
        let project = Project::new(&config, source);
        let read_locale =
            || fs::read_to_string(project.sample.dir.path().join(".git/locale")).unwrap();

        let (exit, first) = project.run_target("rust", &[], &[("LC_ALL", "fr_FR.UTF-8")]);
        assert_eq!(exit, 0, "{mode}: {first}");
        assert_eq!(
            read_locale(),
            "LC_ALL=fr_FR.UTF-8\nLANG=de_DE.UTF-8\n",
            "{mode}"
        );

        let before = project.count();
        let (exit, second) = project.run_target("rust", &[], &[("LC_ALL", "C")]);
        assert_eq!(exit, 0, "{mode}: {second}");
        assert_eq!(project.count(), before + 1, "{mode}: {second}");
        assert!(second["targets"][0]["reused"].is_null(), "{mode}: {second}");
        assert_eq!(
            second["targets"][0]["cache"]["changed_environment"],
            serde_json::json!(["LC_ALL"]),
            "{mode}: {second}"
        );
        assert_eq!(read_locale(), "LC_ALL=C\nLANG=de_DE.UTF-8\n", "{mode}");
    }
}
