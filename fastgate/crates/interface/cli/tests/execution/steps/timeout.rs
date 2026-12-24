//! A step that reaches its time limit says so, with its name, the limit and its log, and the run
//! adds no internal error beside it.
use super::*;

/// Two one-thread targets need a step that runs past its limit. With a target beside them that
/// needs no step, the step runs in a worker of its own, whose report the run merges; without one,
/// it does not. Both runs, in JSON and in text, say why the targets did not run.
#[test]
fn a_step_over_its_time_limit_says_so_and_raises_no_internal_error() {
    for beside in [false, true] {
        let sample = Sample::new();
        let path = sample.dir.path().join("slow-step.toml");
        let other = if beside {
            "[target.beside]\nrunner = \"command\"\ncommand = [\"true\"]\nparallel = true\n"
        } else {
            ""
        };
        let config = format!(
            r#"[share]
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
{other}"#
        );
        common::write_project(&path, &config).unwrap();
        let config = path.to_str().unwrap();
        let out = sample.run_env(
            &["run", "--config", config, "--no-cache", "--json"],
            &[common::FIXED_QUEUE],
        );
        let doc: Value = serde_json::from_slice(&out.stdout).expect("a report");
        assert_eq!(code(&out), 3, "beside {beside}: {doc}");
        let diagnostics = doc["diagnostics"].as_array().expect("diagnostics");
        assert!(
            diagnostics.iter().all(|d| d["code"] != "FG1999"),
            "beside {beside}: a step's time limit is no internal error: {doc}"
        );
        for name in ["after", "second"] {
            let said = diagnostics
                .iter()
                .find(|d| d["target"] == name)
                .and_then(|d| d["cause"].as_str())
                .unwrap_or_else(|| panic!("beside {beside}: no error for `{name}`: {doc}"));
            assert!(
                said.contains("step `slow` failed: the step ran past its time limit of 1s; see ")
                    && said.ends_with("step.slow.log"),
                "beside {beside}: {said}"
            );
        }
        let out = sample.run_env(
            &["run", "--config", config, "--no-cache"],
            &[common::FIXED_QUEUE],
        );
        let text = [out.stdout.as_slice(), &out.stderr].concat();
        let text = String::from_utf8_lossy(&text);
        assert_eq!(code(&out), 3, "beside {beside}: {text}");
        assert!(
            !text.contains("FG1999") && text.contains("ran past its time limit of 1s"),
            "beside {beside}: {text}"
        );
    }
}
