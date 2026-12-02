use crate::common::{Sample, code};
use std::fs;

const TY: &str = include_str!("../../../../lint/tests/fakes/ty.sh");

fn fixture(source: &str) -> Sample {
    let sample = Sample::new();
    let root = sample.dir.path();
    fs::create_dir_all(root.join("app/pkg")).unwrap();
    fs::write(root.join("app/pkg/a.py"), source).unwrap();
    fs::write(root.join("app/ty"), TY).unwrap();
    fs::write(
        root.join("fast-gate.toml"),
        r#"[target.python-types]
rung = "typecheck"
runner = "ty"
root = "app"
paths = ["pkg"]
reads = ["app/pkg/*.py"]
launcher = ["sh"]
executable = "./ty"
version = "1.0.0"
"#,
    )
    .unwrap();
    sample
}

#[test]
fn ty_turns_sarif_errors_into_native_findings() {
    let sample = fixture("x: int = 'broken'\n");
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
    let sample = fixture("x: int = 1\n");
    let (doc, out) = sample.json(&["typecheck", "python-types"]);
    assert_eq!(code(&out), 0, "{doc}");
    assert_eq!(doc["units"][0]["status"], "passed");
    assert_eq!(doc["units"][0]["checked"], 1);
}

#[test]
fn ty_unavailable_or_incomplete_is_not_a_pass() {
    let sample = fixture("# incomplete\n");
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
