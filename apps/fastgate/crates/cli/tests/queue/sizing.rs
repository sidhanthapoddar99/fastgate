use crate::common::{assert_json_exit, code, stderr};
use serde_json::Value;

const MIB: u64 = 1 << 20;

fn estimated(sample: &crate::common::Sample, cap: &str, body: &str) -> (i32, Value) {
    let output = sample.run(&[
        "queue",
        "exec",
        "--json",
        "--threads",
        "1",
        "--memory",
        cap,
        "--estimate",
        "workload-a",
        "--",
        "sh",
        "-ec",
        body,
    ]);
    let status = code(&output);
    assert!(!output.stdout.is_empty(), "{}", stderr(&output));
    (status, assert_json_exit(&output, status))
}

#[test]
fn an_estimated_grant_respects_the_declared_ceiling() {
    if crate::common::guard_off() {
        return;
    }
    let sample = super::sample();
    let (code, cold) = estimated(&sample, "512MiB", "true");
    assert_eq!(code, 0, "{cold}");
    assert_eq!(cold["exec"]["memory"], 512 * MIB);
    assert_eq!(cold["exec"]["requested"]["memory"], 512 * MIB);
    assert_eq!(cold["exec"]["requested"]["threads_min"], 1);
    assert_eq!(cold["exec"]["requested"]["threads_max"], 1);
    let (code, capped) = estimated(&sample, "128MiB", "true");
    assert_eq!(code, 0, "{capped}");
    assert_eq!(capped["exec"]["memory"], 128 * MIB);
    assert_eq!(capped["exec"]["class"], "edit");
    assert!(capped["exec"]["expected_ms"].is_number());
}

#[test]
fn an_overrun_of_a_reduced_cap_cannot_pass() {
    if crate::common::guard_off() {
        return;
    }
    let sample = super::sample();
    let (code, cold) = estimated(&sample, "512MiB", "true");
    assert_eq!(code, 0, "{cold}");
    let (code, overrun) = estimated(
        &sample,
        "512MiB",
        r#"exec python3 -c 'data = bytearray(384 * 1024 * 1024); print(len(data))'"#,
    );
    assert_eq!(code, 3, "{overrun}");
    assert!(overrun["exec"]["memory"].as_u64().unwrap() < 384 * MIB);
    assert_eq!(overrun["exec"]["ended"], "retired", "{overrun}");
    assert!(overrun.to_string().contains("hard memory cap"), "{overrun}");
    let (code, retry) = estimated(&sample, "512MiB", "true");
    assert_eq!(code, 0, "{retry}");
    assert_eq!(retry["exec"]["memory"], 512 * MIB);
}

#[test]
fn a_could_not_run_result_at_a_reduced_cap_restores_the_cold_cap() {
    if crate::common::guard_off() {
        return;
    }
    let sample = super::sample();
    let (code, cold) = estimated(&sample, "512MiB", "true");
    assert_eq!(code, 0, "{cold}");
    let (code, refused) = estimated(&sample, "512MiB", "exit 3");
    assert_eq!(code, 3, "{refused}");
    assert_eq!(refused["exec"]["memory"], 256 * MIB);
    let (code, retry) = estimated(&sample, "512MiB", "true");
    assert_eq!(code, 0, "{retry}");
    assert_eq!(retry["exec"]["memory"], 512 * MIB);
}
