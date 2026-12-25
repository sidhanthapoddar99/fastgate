//! Display colour hints, target locale precedence, and the names that `variables.keep` hands on in inherit mode.

use super::reuse::{PROBE, Project, UNIT, app};
use crate::common::{code, commit, stdout};
use serde_json::Value;

#[test]
fn target_lang_drops_fixed_lc_all_in_process_and_key() {
    let lang = |lang: &str| app(&format!("env: {{ LANG: {lang} }}"));
    let project = Project::new("", &lang("fr_FR.UTF-8"), PROBE);

    let (exit, first) = project.run_target(
        UNIT,
        &[],
        &[("LANG", "en_US.UTF-8"), ("LC_ALL", "en_US.UTF-8")],
    );
    assert_eq!(exit, 0, "{first}");
    assert_eq!(project.count(), 1, "{first}");
    project.assert_seen(&[("LANG", Some("fr_FR.UTF-8")), ("LC_ALL", None)]);

    // Different inherited locale still reuses the target's pass.
    project.assert_reuses_origin(
        UNIT,
        &[("LANG", "C"), ("LC_ALL", "C")],
        first["run_id"].as_str().unwrap(),
    );

    // Changing the target's own LANG misses and names LANG (not LC_ALL).
    let updated = lang("de_DE.UTF-8");
    let sample = &project.sample;
    sample.config(&[("boundaries/app.yaml", &updated)]);
    commit(sample.dir.path(), "change the check's LANG");
    let before = project.count();
    let (exit, second) = project.run_target(UNIT, &[], &[("LANG", "C"), ("LC_ALL", "C")]);
    assert_eq!(exit, 0, "{second}");
    assert_eq!(project.count(), before + 1, "{second}");
    project.assert_seen(&[("LANG", Some("de_DE.UTF-8")), ("LC_ALL", None)]);
    assert_eq!(
        second["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["LANG"]),
        "{second}"
    );

    // Strict mode also drops fixed LC_ALL when the target sets LANG.
    sample.config(&[
        ("fastgate.yaml", "checks: { variables: { mode: strict } }\n"),
        ("boundaries/app.yaml", &lang("es_ES.UTF-8")),
    ]);
    let (exit, strict_run) = project.run_target(UNIT, &["--no-cache"], &[("LC_ALL", "C")]);
    assert_eq!(exit, 0, "{strict_run}");
    project.assert_seen(&[("LANG", Some("es_ES.UTF-8")), ("LC_ALL", None)]);
}

#[test]
fn a_variable_both_kept_and_removed_is_a_config_error() {
    let checks = "checks: { variables: { keep: [PROJECT_SESSION], remove: [PROJECT_SESSION] } }\n";
    let project = Project::new(checks, &app(""), "#[test]\nfn ok() {}\n");
    let out = project.invoke(&["check", "--json"], &[]);
    assert_eq!(code(&out), 2, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).unwrap();
    let told = |row: &Value| {
        let cause = row["cause"].as_str().unwrap_or_default();
        let overlap = "`PROJECT_SESSION` cannot appear in both";
        row["location"]["key"] == "checks.variables.keep[0]" && cause.contains(overlap)
    };
    let rows = doc["diagnostics"].as_array().unwrap();
    assert!(rows.iter().any(told), "expected the overlap: {doc}");
}

#[test]
fn a_kept_name_wins_over_builtin_and_locale_names_in_both_modes() {
    for mode in ["inherit", "strict"] {
        let checks =
            format!("checks: {{ variables: {{ mode: {mode}, keep: [DISPLAY, LANG] }} }}\n");
        let project = Project::new(&checks, &app(""), PROBE);

        let (exit, first) = project.run_target(
            UNIT,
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
            UNIT,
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
            UNIT,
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
            UNIT,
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
fn a_name_omitted_from_the_pass_key_cannot_be_kept() {
    let checks = "checks: { variables: { mode: strict, keep: [OLDPWD] } }\n";
    let project = Project::new(checks, &app(""), "#[test]\nfn runs() {}\n");
    let (exit, report) = project.run_target(UNIT, &[], &[("OLDPWD", "/one")]);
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
fn a_kept_lc_all_wins_over_the_drop_for_a_checks_lang() {
    let checks = "checks: { variables: { keep: [LC_ALL] } }\n";
    let project = Project::new(checks, &app("env: { LANG: de_DE.UTF-8 }"), PROBE);

    let (exit, first) = project.run_target(UNIT, &[], &[("LC_ALL", "fr_FR.UTF-8")]);
    assert_eq!(exit, 0, "{first}");
    project.assert_seen(&[
        ("LC_ALL", Some("fr_FR.UTF-8")),
        ("LANG", Some("de_DE.UTF-8")),
    ]);

    let (exit, second) = project.run_target(UNIT, &[], &[("LC_ALL", "C")]);
    assert_eq!((exit, project.count()), (0, 2), "{second}");
    assert!(second["targets"][0]["reused"].is_null(), "{second}");
    assert_eq!(
        second["targets"][0]["cache"]["changed_environment"],
        serde_json::json!(["LC_ALL"]),
        "{second}"
    );
    project.assert_seen(&[("LC_ALL", Some("C")), ("LANG", Some("de_DE.UTF-8"))]);
}
