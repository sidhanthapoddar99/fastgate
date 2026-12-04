use super::{RECORD, project, toolchain, tools};
use crate::common::Sample;
use crate::common::fixture;
use serde_json::Value;
use std::{fs, path::Path};

#[test]
fn producer_memory_limit_preserves_the_plain_verdict() {
    if crate::common::guard_off() {
        return;
    }
    let sample = project("#[test] fn passes() {}\n");
    fs::write(
        sample.dir.path().join("build.rs"),
        r#"
        fn main() {
            let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
            if output.components().any(|part| part.as_os_str() == "fastgate-producer") {
                let mut retained = Vec::new();
                for _ in 0..128 {
                    retained.push(vec![0xbdu8; 16 << 20]);
                }
                std::hint::black_box(retained);
            }
        }
        "#,
    )
    .unwrap();
    let (baseline, observed) = measure(&sample, 0);
    assert_eq!(baseline["cases"], observed["cases"]);
    assert_eq!(observed["cases"]["passed"], 1);
    let log = Path::new(observed["targets"][0]["log"].as_str().unwrap());
    let text = fs::read_to_string(log).unwrap();
    let limit = text
        .lines()
        .find(|line| line.contains("Rust recorder memory limit reached"))
        .unwrap_or_else(|| panic!("{text}"));
    for counter in ["max", "oom_kill"] {
        let value = limit
            .split_once(&format!("{counter} "))
            .and_then(|(_, rest)| rest.split([',', ')', ' ']).next())
            .and_then(|value| value.parse::<u64>().ok());
        assert!(value.is_some_and(|value| value > 0), "{limit}");
    }
    assert!(!log.with_extension("cases.json").exists());
}

#[test]
fn recorder_watchdog_retires_only_the_optional_child() {
    if crate::common::guard_off() {
        return;
    }
    let sample = scoped_project(
        r#"
        std::fs::write(group.join("memory.high"), "33554432").unwrap();
        let fixed = vec![0xa3u8; 192 << 20];
        loop {
            std::hint::black_box(vec![0x1fu8; 16 << 20]);
            std::hint::black_box(&fixed);
        }
        "#,
    );
    let (baseline, observed) = measure(&sample, 0);
    assert_eq!(baseline["cases"], observed["cases"]);
    assert_eq!(observed["cases"]["passed"], 1);
    let log = Path::new(observed["targets"][0]["log"].as_str().unwrap());
    let text = fs::read_to_string(log).unwrap();
    assert!(
        text.contains("Rust recorder memory pressure stayed above"),
        "{text}"
    );
    assert!(!log.with_extension("cases.json").exists());
}

#[test]
fn ancestor_memory_kill_with_a_live_recorder_is_could_not_run() {
    if crate::common::guard_off() {
        return;
    }
    let sample = scoped_project(
        r#"
        // Fault injection into this fixture's own recorder child only. The independently
        // funded parent keeps its real memory cap.
        std::fs::write(group.join("memory.max"), "1610612736").unwrap();
        // Keep the child populated long enough for the supervised parent's live sample.
        std::thread::sleep(std::time::Duration::from_millis(1400));
        let mut retained = Vec::new();
        for _ in 0..128 {
            retained.push(vec![0xbau8; 16 << 20]);
        }
        std::hint::black_box(retained);
        "#,
    );
    let (baseline, observed) = measure(&sample, 3);
    assert_eq!(baseline["cases"]["passed"], 1);
    assert_eq!(observed["verdict"]["state"], "could_not_run");
    assert_ne!(observed["cases"]["passed"], 1);
    let diagnostics = observed["diagnostics"].as_array().unwrap();
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic["code"] == "FG8024"),
        "{observed}"
    );
    assert!(
        observed["verdict"]["reason"]
            .as_str()
            .unwrap()
            .contains("optional Rust recorder was active"),
        "{observed}"
    );
}

fn scoped_project(body: &str) -> Sample {
    let sample = project("#[test] fn passes() {}\n");
    let before = r#"
        fn main() {
            let output = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
            if !output.components().any(|part| part.as_os_str() == "fastgate-producer") {
                return;
            }
            let membership = std::fs::read_to_string("/proc/self/cgroup").unwrap();
            let group = membership.trim().strip_prefix("0::/").unwrap();
            let producer = std::path::Path::new("/sys/fs/cgroup").join(group);
            assert_eq!(producer.file_name().unwrap(), "cargo-producer");
            let group = producer.parent().unwrap();
            assert_eq!(group.file_name().unwrap(), "rust-recorder");
            assert!(group.parent().unwrap().join("verdict/cgroup.procs").is_file());
    "#;
    fs::write(
        sample.dir.path().join("build.rs"),
        format!("{before}\n{body}\n}}"),
    )
    .unwrap();
    sample
}

fn measure(sample: &Sample, expected: i32) -> (Value, Value) {
    let (path, home, rustup) = toolchain(sample);
    let plain: Vec<_> = tools(&path, &home, &rustup)
        .into_iter()
        .chain([("FG_TEST_COLD_MEMORY_MIB", "768")])
        .collect();
    let recorded: Vec<_> = plain
        .iter()
        .copied()
        .chain(RECORD.iter().copied())
        .collect();
    (
        execute(sample, &plain, 0),
        execute(sample, &recorded, expected),
    )
}

fn execute(sample: &Sample, environment: &[(&str, &str)], expected: i32) -> Value {
    let (mut command, _runtime) =
        fixture::command(sample.dir.path(), &sample.home.path().join("fastgate"));
    let output = command
        .args(["run", "rust", "--json"])
        .env_remove("CARGO_INCREMENTAL")
        .envs(environment.iter().copied())
        .output()
        .unwrap();
    assert_eq!(
        crate::common::code(&output),
        expected,
        "{}\n{}",
        crate::common::stdout(&output),
        crate::common::stderr(&output)
    );
    serde_json::from_slice(&output.stdout).unwrap()
}
