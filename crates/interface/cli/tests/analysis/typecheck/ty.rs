use crate::common::{Sample, code};
use std::fs;

const TY: &str = include_str!("../../../../../checks/lint/tests/fakes/ty.sh");

fn fixture(source: &str, paths: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("app/pkg")).unwrap();
    fs::write(root.join("app/pkg/a.py"), source).unwrap();
    fs::write(root.join("app/ty"), TY).unwrap();
    fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"[target.python-types]
rung = "typecheck"
runner = "ty"
root = "app"
paths = ["{paths}"]
reads = ["app/pkg/*.py"]
launcher = ["sh"]
executable = "./ty"
version = "1.0.0"
"#
        ),
    )
    .unwrap();
    sample
}

#[test]
fn ty_turns_sarif_errors_into_native_findings() {
    let sample = fixture("x: int = 'broken'\n", "pkg");
    let (doc, out) = sample.json(&["typecheck", "python-types"]);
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
fn ty_passes_only_with_a_complete_clean_report() {
    let sample = fixture("x: int = 1\n", "pkg");
    let (doc, out) = sample.json(&["typecheck", "python-types"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["units"][0]["status"], "passed");
    assert_eq!(doc["units"][0]["checked"], 1);
}

#[test]
fn ty_unavailable_or_incomplete_is_not_a_pass() {
    let sample = fixture("# incomplete\n", "pkg");
    let check = || {
        let (doc, out) = sample.json(&["typecheck", "python-types"]);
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
    let sample = fixture("x: int = 1\n", "pkg/*.py");
    fs::write(
        sample.dir.path().join("app/pkg/b.py"),
        "x: int = 'broken'\n",
    )
    .unwrap();
    let (doc, output) = sample.json(&["typecheck", "python-types"]);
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
fn ty_rejects_the_wrong_pinned_version() {
    let sample = fixture("x: int = 1\n", "pkg");
    fs::write(
        sample.dir.path().join("app/ty"),
        TY.replace("ty 1.0.0", "ty 1.1.0"),
    )
    .unwrap();
    let (doc, out) = sample.json(&["typecheck", "python-types"]);
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["units"][0]["status"], "not-run");
    assert!(
        doc["diagnostics"][0]["cause"]
            .as_str()
            .unwrap()
            .contains("did not match the configured version")
    );
}

#[test]
fn ty_scrubs_overrides_for_both_the_version_probe_and_check() {
    let sample = fixture("x: int = 1\n", "pkg");
    let (doc, out) = sample.json_env(
        &["typecheck", "python-types"],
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
}

#[test]
fn ty_reports_a_warning_in_its_verified_config() {
    let sample = fixture("# config-warning\n", "pkg");
    fs::write(
        sample.dir.path().join("app/ty.toml"),
        "[rules]\nunknown-rule = 'error'\n",
    )
    .unwrap();
    let (doc, out) = sample.json(&["typecheck", "python-types"]);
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
