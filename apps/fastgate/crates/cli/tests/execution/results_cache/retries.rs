use super::run_with_sample_rate;
use crate::common::{LIGHT_JOBS, Sample, code, stdout};
use std::fs;

mod native;

#[test]
#[ignore = "requires the user systemd manager"]
fn a_junit_pass_without_retry_evidence_runs_again() {
    let fixture = Sample::new();
    command_report(&fixture, r#"<testcase name="works" time="0.01"/>"#);
    for _ in 0..2 {
        let (doc, out) = run_with_sample_rate(&fixture, "0");
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
        assert!(
            doc["cache"][0]["why"]
                .as_str()
                .unwrap()
                .contains("zero retries"),
            "{doc}"
        );
    }
}

#[test]
#[ignore = "requires the user systemd manager"]
fn a_pass_after_retry_fails_and_runs_again() {
    for retry in [
        "<flakyFailure/><flakyError/>",
        r#"<properties><property name="fastgate.retries" value="2"/></properties>"#,
    ] {
        let fixture = Sample::new();
        command_report(
            &fixture,
            &format!(r#"<testcase name="works" time="0.01">{retry}</testcase>"#),
        );
        for _ in 0..2 {
            let (doc, out) = run_with_sample_rate(&fixture, "0");
            assert_eq!(code(&out), 1, "{doc}");
            assert_eq!(doc["failures"][0]["case"], "works", "{doc}");
            assert_eq!(doc["failures"][0]["why"], "flaky", "{doc}");
            assert_eq!(doc["failures"][0]["retries"], 2, "{doc}");
            assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{doc}");
            assert!(
                doc["cache"][0]["why"]
                    .as_str()
                    .unwrap()
                    .contains("after a retry"),
                "{doc}"
            );
        }
        let out = fixture.run_env(&["run", "--no-cache", "t"], &[LIGHT_JOBS]);
        assert_eq!(code(&out), 1, "{}", stdout(&out));
        assert!(
            stdout(&out).contains("works flaky: passed after 2 retries"),
            "{}",
            stdout(&out)
        );
    }
}

fn command_report(fixture: &Sample, testcase: &str) {
    let root = fixture.dir.path();
    fs::write(
        root.join("fastgate.toml"),
        r#"[target.t]
runner = "command"
junit = true
cache-inputs = "declared"
command = ["/bin/cp", "test.xml", "{junit}"]
owns = ["test.xml"]
"#,
    )
    .unwrap();
    fs::write(
        root.join("test.xml"),
        format!("<testsuite tests=\"1\">{testcase}</testsuite>"),
    )
    .unwrap();
}

#[test]
#[ignore = "requires the user systemd manager and the Rust toolchain"]
fn both_nextest_engines_keep_project_retries_off() {
    for runner in ["fastgate", "nextest"] {
        let fixture = Sample::new();
        super::rust::prepare(&fixture, runner);
        let root = fixture.dir.path();
        fs::create_dir(root.join(".config")).unwrap();
        fs::write(
            root.join(".config/nextest.toml"),
            "[profile.default]\nretries = 1\n[[profile.default.overrides]]\nfilter = 'all()'\nretries = 1\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            r#"#[test]
fn check() {
    assert_eq!(std::env::var("NEXTEST_ATTEMPT").as_deref(), Ok("2"));
}"#,
        )
        .unwrap();
        for _ in 0..2 {
            let (doc, out) = super::rust::run(&fixture, "--cache", &[]);
            assert_eq!(code(&out), 1, "{runner}: {doc}");
            let tool = doc["targets"][0]["tool"].as_str().unwrap();
            assert!(
                tool.starts_with(if runner == "fastgate" {
                    "fastgate nextest "
                } else {
                    "cargo-nextest "
                }),
                "{runner}: {doc}"
            );
            assert_eq!(doc["failures"][0]["why"], "failed", "{runner}: {doc}");
            assert_eq!(doc["cache"][0]["decision"], "unkeyable", "{runner}: {doc}");
            assert_eq!(
                doc["cache"][0]["why"], "the run did not pass",
                "{runner}: {doc}"
            );
        }
    }
}
