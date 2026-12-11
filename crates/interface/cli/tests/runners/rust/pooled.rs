//! A pool's cases run one after another on one supervisor per worker, each still the leader of
//! its own process group, with only its own CPU counted, and a supervisor's failure reads as a
//! supervisor started for that case alone would give it.

use super::{TARGET, assert_tool, project, run, run_with};
use crate::common::Sample;
use serde_json::Value;
use std::fs;

/// Runs every case of the target on one worker, so the cases share one supervisor.
fn one_worker(sample: &Sample) {
    let config = sample.dir.path().join("fastgate.toml");
    fs::write(&config, format!("{TARGET}threads = 1\n")).unwrap();
}

/// The run's reason, for a run that could not supply a verdict.
fn reason(report: &Value) -> &str {
    assert_eq!(report["verdict"]["state"], "could_not_run", "{report}");
    report["verdict"]["reason"].as_str().expect("a reason")
}

#[test]
fn cases_at_one_thread_share_one_supervisor_and_keep_their_own_groups() {
    let sample = project(
        r#"
        fn snap(case: &str) {
            let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
            let (_, fields) = stat.rsplit_once(')').unwrap();
            let fields: Vec<&str> = fields.split_whitespace().collect();
            let line = format!("{} {} {}", std::process::id(), fields[1], fields[2]);
            std::fs::write(case, line).unwrap();
        }
        #[test] fn a() { snap("case-a"); }
        #[test] fn b() { snap("case-b"); }
        #[test] fn c() { snap("case-c"); }
        "#,
    );
    one_worker(&sample);
    let result = run(&sample, 0);
    assert_tool(&result);
    assert_eq!(result["targets"][0]["cases"]["passed"], 3, "{result}");
    let seen: Vec<[String; 3]> = ["case-a", "case-b", "case-c"]
        .iter()
        .map(|name| {
            let text = fs::read_to_string(sample.dir.path().join(name)).unwrap();
            let parts: Vec<String> = text.split(' ').map(str::to_owned).collect();
            <[String; 3]>::try_from(parts).unwrap()
        })
        .collect();
    for [pid, _, group] in &seen {
        assert_eq!(
            pid, group,
            "each case leads its own process group: {seen:?}"
        );
    }
    assert!(
        seen.iter().all(|[_, parent, _]| *parent == seen[0][1]),
        "one supervisor ran every case: {seen:?}"
    );
    assert!(
        seen[0][0] != seen[1][0] && seen[1][0] != seen[2][0] && seen[0][0] != seen[2][0],
        "each case is its own process: {seen:?}"
    );
}

/// Three cases that each use 0.5 s of CPU, read from the kernel's own count for the case process.
const BURN: &str = r#"
fn cpu_ticks() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
    let fields: Vec<&str> = stat[stat.rfind(')').unwrap() + 2..].split(' ').collect();
    fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap()
}
fn burn() {
    let mut x = 0_u64;
    while cpu_ticks() < 50 {
        for i in 0..100_000 { x = std::hint::black_box(x.wrapping_mul(31).wrapping_add(i)); }
    }
}
#[test] fn burns_one() { burn(); }
#[test] fn burns_two() { burn(); }
#[test] fn burns_three() { burn(); }
"#;

#[test]
fn cases_on_one_supervisor_count_only_their_own_cpu() {
    let sample = project(BURN);
    one_worker(&sample);
    let report = run(&sample, 0);
    let target = &report["targets"][0];
    if target["peak_scope"] != "cgroup slice" {
        assert!(target["cpu_ms"].is_null(), "{report}");
        return;
    }
    let cpu = target["cpu_ms"].as_u64().expect("measured CPU");
    let build = target["phases"]["build_cpu_ms"]
        .as_u64()
        .expect("measured build CPU");
    // Counted again with every earlier case's, the three would count 3 s instead of 1.5 s.
    let cases = cpu.saturating_sub(build);
    assert!(
        (1_400..2_250).contains(&cases),
        "the cases' CPU counts once each: {cases} ms of {report}"
    );
}

#[test]
fn a_case_over_its_output_bound_fails_with_the_supervisors_status_and_reason() {
    let sample = project(
        r#"
        #[test] fn big() {
            use std::io::Write;
            let line = "x".repeat(1 << 20);
            for _ in 0..6 { let _ = writeln!(std::io::stdout(), "{line}"); }
            std::thread::sleep(std::time::Duration::from_secs(5));
        }
        "#,
    );
    one_worker(&sample);
    let report = run_with(&sample, 3, &[]);
    let reason = reason(&report);
    assert!(
        reason.starts_with("the case supervisor did not prove retirement (exit status: 125): ")
            && reason.ends_with(
                "fastgate: case supervision failed: the case supervisor was cancelled\n"
            ),
        "{reason}"
    );
}

#[test]
fn a_supervisor_its_case_killed_fails_with_its_signal() {
    let sample = project(
        r#"
        #[test] fn kills_its_supervisor() {
            let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
            let parent = stat[stat.rfind(')').unwrap() + 2..].split(' ').nth(1).unwrap().to_owned();
            std::process::Command::new("kill").args(["-KILL", &parent]).status().unwrap();
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
        "#,
    );
    one_worker(&sample);
    let report = run_with(&sample, 3, &[]);
    let reason = reason(&report);
    assert!(
        reason.starts_with("the case supervisor did not prove retirement (signal: 9 (SIGKILL)): "),
        "{reason}"
    );
}
