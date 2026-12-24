//! Display colour hints, target locale precedence, and `pass-env` overrides in inherit mode.

use super::reuse::{PROBE, Project, RUST_TARGET};
use crate::common::{code, stdout, write};
use serde_json::Value;

#[test]
fn target_lang_drops_fixed_lc_all_in_process_and_key() {
    let config = format!("{RUST_TARGET}env = {{ LANG = 'fr_FR.UTF-8' }}\n");
    let project = Project::new(&config, PROBE);

    let (exit, first) = project.run_target(
        "rust",
        &[],
        &[("LANG", "en_US.UTF-8"), ("LC_ALL", "en_US.UTF-8")],
    );
    assert_eq!(exit, 0, "{first}");
    assert_eq!(project.count(), 1, "{first}");
    project.assert_seen(&[("LANG", Some("fr_FR.UTF-8")), ("LC_ALL", None)]);

    // Different inherited locale still reuses the target's pass.
    project.assert_reuses_origin(
        "rust",
        &[("LANG", "C"), ("LC_ALL", "C")],
        first["run_id"].as_str().unwrap(),
    );

    // Changing the target's own LANG misses and names LANG (not LC_ALL).
    let updated = format!("{RUST_TARGET}env = {{ LANG = 'de_DE.UTF-8' }}\n");
    crate::common::write_project(project.sample.dir.path().join("fastgate.toml"), updated).unwrap();
    crate::common::commit(project.sample.dir.path(), "change target LANG");
    let before = project.count();
    let (exit, second) = project.run_target("rust", &[], &[("LANG", "C"), ("LC_ALL", "C")]);
    assert_eq!(exit, 0, "{second}");
    assert_eq!(project.count(), before + 1, "{second}");
    project.assert_seen(&[("LANG", Some("de_DE.UTF-8")), ("LC_ALL", None)]);
    assert_eq!(
        second["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["LANG"]),
        "{second}"
    );

    // Strict mode also drops fixed LC_ALL when the target sets LANG.
    let strict_config =
        format!("[cache]\nenv-mode = 'strict'\n\n{RUST_TARGET}env = {{ LANG = 'es_ES.UTF-8' }}\n");
    write(
        project.sample.dir.path(),
        "fastgate.toml",
        &crate::common::bounded(strict_config),
    );
    let (exit, strict_run) = project.run_target("rust", &["--no-cache"], &[("LC_ALL", "C")]);
    assert_eq!(exit, 0, "{strict_run}");
    project.assert_seen(&[("LANG", Some("es_ES.UTF-8")), ("LC_ALL", None)]);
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
    for mode in ["inherit", "strict"] {
        let config = format!(
            "[cache]\nenv-mode = '{mode}'\npass-env = ['DISPLAY', 'LANG']\n\n{RUST_TARGET}"
        );
        let project = Project::new(&config, PROBE);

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
        project.assert_seen(&[
            ("DISPLAY", Some(":7")),
            ("LANG", Some("fr_FR.UTF-8")),
            ("LC_ALL", None),
            ("CLAUDECODE", None),
        ]);

        // Noise that is not passed still changes no key.
        project.assert_reuses_origin(
            "rust",
            &[
                ("DISPLAY", ":7"),
                ("LANG", "fr_FR.UTF-8"),
                ("LC_ALL", "C"),
                ("CLAUDECODE", "2"),
            ],
            first["run_id"].as_str().unwrap(),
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
        project.assert_seen(&[
            ("DISPLAY", Some(":8")),
            ("LANG", Some("fr_FR.UTF-8")),
            ("LC_ALL", None),
            ("CLAUDECODE", None),
        ]);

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
        project.assert_seen(&[
            ("DISPLAY", Some(":8")),
            ("LANG", Some("de_DE.UTF-8")),
            ("LC_ALL", None),
            ("CLAUDECODE", None),
        ]);
    }
}

#[test]
fn pass_env_refuses_a_name_omitted_from_the_pass_key() {
    let config = format!("[cache]\nenv-mode = 'strict'\npass-env = ['OLDPWD']\n\n{RUST_TARGET}");
    let project = Project::new(&config, "#[test]\nfn runs() {}\n");
    let (exit, report) = project.run_target("rust", &[], &[("OLDPWD", "/one")]);
    assert_eq!(exit, 2, "{report}");
    assert!(
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["code"] == fastgate_diag::codes::config::BAD_VALUE.id),
        "{report}"
    );
}

#[test]
fn pass_env_lc_all_wins_over_target_lang_drop() {
    let config = format!(
        "[cache]\npass-env = ['LC_ALL']\n\n{RUST_TARGET}env = {{ LANG = 'de_DE.UTF-8' }}\n"
    );
    let project = Project::new(&config, PROBE);

    let (exit, first) = project.run_target("rust", &[], &[("LC_ALL", "fr_FR.UTF-8")]);
    assert_eq!(exit, 0, "{first}");
    project.assert_seen(&[
        ("LC_ALL", Some("fr_FR.UTF-8")),
        ("LANG", Some("de_DE.UTF-8")),
    ]);

    let (exit, second) = project.run_target("rust", &[], &[("LC_ALL", "C")]);
    assert_eq!((exit, project.count()), (0, 2), "{second}");
    assert!(second["targets"][0]["reused"].is_null(), "{second}");
    assert_eq!(
        second["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["LC_ALL"]),
        "{second}"
    );
    project.assert_seen(&[("LC_ALL", Some("C")), ("LANG", Some("de_DE.UTF-8"))]);
}
