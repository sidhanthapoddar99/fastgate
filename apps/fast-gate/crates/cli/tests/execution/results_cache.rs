use crate::common::{Sample, code, stdout};
use serde_json::{Value, json};
use std::path::Path;

#[test]
fn delta_runs_targets_without_observed_evidence_and_keeps_the_explanation() {
    let s = Sample::new();
    let (changed, first) = s.json(&["run", "--changed", "HEAD~1"]);
    let (delta, next) = s.json(&["run", "--delta", "HEAD~1"]);
    assert_eq!(code(&first), 0, "{}", stdout(&first));
    assert_eq!(code(&next), 0, "{}", stdout(&next));
    assert_eq!(changed["base"], delta["base"]);
    assert_eq!(delta["targets"][0]["status"], "passed");
    assert_eq!(
        delta["cache"],
        json!([{
            "target": "t",
            "decision": "unkeyable",
            "why": "ordinary results caching was unavailable for this run"
        }])
    );
    let dir = Path::new(delta["run_dir"].as_str().expect("run dir"));
    let bytes = std::fs::read(dir.join("cache.json")).expect("retained explanation");
    assert_eq!(
        serde_json::from_slice::<Value>(&bytes).expect("json"),
        delta["cache"]
    );
}

#[test]
fn rerun_and_filtered_runs_bypass_reuse() {
    let s = Sample::new();
    for extra in [vec!["--rerun"], vec!["--no-cache"], vec!["--case", "t"]] {
        let (doc, out) = s.json(&[vec!["run", "t"], extra].concat());
        assert_eq!(code(&out), 0, "{doc}");
        assert_eq!(doc["cache"][0]["decision"], "bypassed");
        assert_eq!(doc["targets"][0]["status"], "passed");
    }
}

#[test]
fn landing_explicitly_bypasses_result_reuse() {
    let s = Sample::new();
    let out = s.run_env(&["run", "t", "--json"], &[("CTL_MERGE", "1")]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("run document");
    assert_eq!(doc["targets"][0]["status"], "passed");
    assert_eq!(
        doc["cache"][0],
        json!({
            "target": "t",
            "decision": "bypassed",
            "why": "landing checks use the full selection"
        })
    );
}

#[test]
fn why_shows_the_reason_even_with_only_summary_output() {
    let s = Sample::new();
    let out = s.run(&["run", "t", "--quiet", "--why"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(
        stdout(&out).contains("cache t — ordinary results caching was unavailable for this run")
    );
}

// The ordinary path runs with the real kernel guard, including on its sampled rerun.
#[test]
#[ignore = "requires supported strace and the user systemd manager"]
fn an_ordinary_hit_reports_its_origin_and_a_sampled_verdict_can_disable_reuse() {
    let fixture = Sample::new();
    configure_ordinary_fixture(&fixture);
    let (first, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{first}");
    assert_eq!(first["cache"][0]["decision"], "miss", "{first}");

    let (again, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{again}");
    assert_eq!(again["cache"][0]["decision"], "hit", "{again}");
    assert!(
        again["cache"][0]["why"]
            .as_str()
            .unwrap()
            .contains(first["run_id"].as_str().unwrap())
    );

    let (sampled, result) = run_with_sample_rate(&fixture, "10000");
    assert_eq!(code(&result), 1, "{sampled}");
    assert!(
        sampled["cache"][0]["why"]
            .as_str()
            .unwrap()
            .contains("cache is disabled"),
        "{sampled}"
    );

    let (disabled, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{disabled}");
    assert_eq!(disabled["cache"][0]["decision"], "unkeyable", "{disabled}");
    assert!(
        disabled["cache"][0]["why"]
            .as_str()
            .unwrap()
            .contains("cache is disabled")
    );
}

fn configure_ordinary_fixture(fixture: &Sample) {
    let settings = fixture.home.path().join("fastgate");
    std::fs::create_dir(&settings).unwrap();
    std::fs::write(
        settings.join("config.toml"),
        "[reserve]\ndisk-floor = \"1GiB\"\n",
    )
    .unwrap();
    std::fs::write(
        fixture.dir.path().join("fast-gate.toml"),
        r#"[target.t]
runner = "command"
command = ["/bin/sh", "-c", 'test "$FASTGATE_CACHE_SAMPLE_BPS" = 0']
"#,
    )
    .unwrap();
}

fn run_with_sample_rate(fixture: &Sample, rate: &str) -> (Value, std::process::Output) {
    fixture.json_env(
        &["run", "--cache", "t"],
        &[
            ("FASTGATE_GUARD", "required"),
            ("FASTGATE_CACHE_SAMPLE_BPS", rate),
            crate::common::LIGHT_JOBS,
        ],
    )
}

#[test]
#[ignore = "requires the user systemd manager"]
fn declared_mode_reuses_a_pass_and_rechecks_the_entire_selection() {
    let fixture = Sample::new();
    configure_ordinary_fixture(&fixture);
    std::fs::write(
        fixture.dir.path().join("fast-gate.toml"),
        r#"[target.t]
runner = "command"
cache-inputs = "declared"
command = ["/bin/sh", "-c", "exit 0"]
owns = ["*.txt"]
"#,
    )
    .unwrap();
    std::fs::write(fixture.dir.path().join("existing.txt"), "before").unwrap();
    let (first, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{first}");
    assert_eq!(first["cache"][0]["decision"], "miss", "{first}");
    assert!(
        first["cache"][0]["why"]
            .as_str()
            .unwrap()
            .contains("declared")
    );
    let (again, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{again}");
    assert_eq!(again["cache"][0]["decision"], "hit", "{again}");

    std::fs::write(fixture.dir.path().join("new.txt"), "now present").unwrap();
    let (added, result) = run_with_sample_rate(&fixture, "0");
    assert_eq!(code(&result), 0, "{added}");
    assert_eq!(added["cache"][0]["decision"], "miss", "{added}");
}
