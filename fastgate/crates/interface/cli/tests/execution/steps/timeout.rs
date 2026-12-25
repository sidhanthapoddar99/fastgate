//! A step that reaches its time limit says so, with its name, the limit and its log, and the run
//! adds no internal error beside it.
use super::*;

/// The report `doc` says for each of `targets` that `step` ran past its `limit`.
pub(super) fn says_so(doc: &Value, targets: [&str; 2], (step, limit): (&str, &str)) {
    let diagnostics = doc["diagnostics"].as_array().expect("diagnostics");
    assert!(
        diagnostics.iter().all(|d| d["code"] != "FG1999"),
        "a step's time limit is no internal error: {doc}"
    );
    let expected =
        format!("recipe `{step}` failed: the step ran past its time limit of {limit}; see ");
    for name in targets {
        let said = diagnostics.iter().find(|d| d["target"] == name);
        let said = said
            .and_then(|d| d["cause"].as_str())
            .unwrap_or_else(|| panic!("no error for `{name}`: {doc}"));
        let log = format!("step.{step}.log");
        assert!(said.contains(&expected) && said.ends_with(&log), "{said}");
    }
}

/// Two targets need a step that runs past its limit, and no target runs beside it. The run says why
/// the targets did not run, in JSON and in text.
#[test]
fn a_step_over_its_time_limit_says_so_and_raises_no_internal_error() {
    let sample = Sample::new();
    let path = sample.dir.path().join("slow-step.toml");
    let config = r#"[machine]
cpu = "8"

[step.slow]
command = ["sh", "-c", "sleep 30"]
timeout = "1s"
[target.after]
runner = "command"
command = ["true"]
needs = ["slow"]
parallel = false
[target.second]
runner = "command"
command = ["true"]
needs = ["slow"]
parallel = false
"#;
    common::write_project(&path, config).unwrap();
    let config = path.to_str().unwrap();
    let out = sample.run_env(
        &["run", "--config", config, "--no-cache", "--json"],
        &[common::FIXED_QUEUE],
    );
    let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
    assert_eq!(code(&out), 3, "{doc}");
    says_so(&doc, ["after", "second"], ("slow", "1s"));
    let out = sample.run_env(
        &["run", "--config", config, "--no-cache"],
        &[common::FIXED_QUEUE],
    );
    let text = [out.stdout.as_slice(), &out.stderr].concat();
    let text = String::from_utf8_lossy(&text);
    assert_eq!(code(&out), 3, "{text}");
    assert!(
        !text.contains("FG1999") && text.contains("ran past its time limit of 1s"),
        "{text}"
    );
}
