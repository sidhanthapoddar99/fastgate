use crate::common::{Sample, code};
use std::fs;

const TY: &str = include_str!("../../../../../checks/lint/tests/fakes/ty.sh");

const TOOL: &str = "tools: { typecheck: { name: ty, version: 1.0.0, run: [sh, ./ty] } }\n";
const UNIT: &str = "python.typecheck";

/// A project whose boundary has the files `paths`, with `source` as the text of the first.
fn fixture(source: &str, paths: &str) -> Sample {
    let python = format!("language: python\nroot: app\npaths: ['{paths}']\nlint: false\n");
    let sample = Sample::with_config(&[
        ("languages/python.yaml", TOOL),
        ("boundaries/python.yaml", &python),
    ]);
    sample.write("app/pkg/a.py", source);
    sample.write("app/ty", TY);
    sample
}

#[test]
fn ty_turns_sarif_errors_into_native_findings() {
    let sample = fixture("x: int = 'broken'\n", "app/pkg/**");
    let (doc, out) = sample.json(&["typecheck", UNIT]);
    assert_eq!(code(&out), 1, "{doc}");
    let unit = &doc["units"][0];
    assert_eq!(unit["tool"], "ty");
    assert_eq!(unit["checked"], 1);
    assert_eq!(unit["status"], "failed");
    let finding = &unit["findings"][0];
    assert_eq!(finding["file"], "app/pkg/a.py");
    assert_eq!(finding["rule"], "invalid-assignment");
    assert_eq!(finding["line"], 1);
    assert_eq!(finding["column"], 10);
}

#[test]
fn ty_unavailable_or_incomplete_is_not_a_pass() {
    let sample = fixture("# incomplete\n", "app/pkg/**");
    let check = || {
        let (doc, out) = sample.json(&["typecheck", UNIT]);
        assert_eq!(code(&out), 3, "{doc}");
        assert_eq!(doc["diagnostics"][0]["exit_class"], "could-not-run");
        assert_eq!(doc["units"][0]["status"], "not-run");
    };
    check();
    fs::remove_file(sample.dir.path().join("app/ty")).unwrap();
    check();
}

#[test]
fn ty_rejects_a_clean_report_that_omits_a_glob_operand() {
    let sample = fixture("x: int = 1\n", "app/pkg/*.py");
    sample.write("app/pkg/b.py", "x: int = 'broken'\n");
    let (doc, output) = sample.json(&["typecheck", UNIT]);
    assert_eq!(code(&output), 3, "{doc}");
    assert_eq!(doc["units"][0]["status"], "not-run");
    assert_eq!(doc["diagnostics"][0]["code"], "FG9004");
    assert!(
        doc["diagnostics"][0]["cause"]
            .as_str()
            .unwrap()
            .contains("omitted a supplied operand")
    );
}

#[test]
fn ty_scrubs_overrides_for_both_the_version_probe_and_check() {
    let sample = fixture("x: int = 1\n", "app/pkg/**");
    let (doc, out) = sample.json_env(
        &["typecheck", UNIT],
        &[
            ("TY_LOG", "off"),
            ("TY_LOG_PROFILE", "true"),
            ("TY_CONFIG_FILE", "absent.toml"),
            ("RAYON_NUM_THREADS", "99"),
            ("TY_UV", "scripts"),
        ],
    );
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["units"][0]["status"], "passed");
    assert_eq!(doc["units"][0]["checked"], 1);
}

#[test]
fn ty_reports_a_warning_in_its_verified_config() {
    let sample = fixture("# config-warning\n", "app/pkg/**");
    sample.write("app/ty.toml", "[rules]\nunknown-rule = 'error'\n");
    let (doc, out) = sample.json(&["typecheck", UNIT]);
    assert_eq!(code(&out), 1, "{doc}");
    let unit = &doc["units"][0];
    assert_eq!(unit["checked"], 1);
    assert_eq!(unit["status"], "failed");
    let warning = unit["findings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|finding| finding["rule"] == "unknown-rule")
        .expect("native config warning");
    assert_eq!(warning["file"], "app/ty.toml");
    assert_eq!(warning["level"], "warning");
}
