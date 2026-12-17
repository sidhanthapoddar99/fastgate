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
fn measured_peaks_do_not_reduce_the_declared_memory_cap() {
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
    let (code, warm) = estimated(
        &sample,
        "512MiB",
        r#"printf '%s\n' "$FASTGATE_LEASE_MEMORY" >> attempts
exec python3 -c 'data = bytearray(384 * 1024 * 1024); print(len(data))'"#,
    );
    assert_eq!(code, 0, "{warm}");
    assert_eq!(warm["exec"]["memory"], 512 * MIB);
    assert_eq!(warm["exec"]["class"], "suite");
    assert!(warm["exec"]["expected_ms"].is_number());
    assert!(warm["exec"]["measured"]["peak"].as_u64().unwrap() >= 384 * MIB);
    let attempts = std::fs::read_to_string(sample.dir.path().join("attempts")).unwrap();
    assert_eq!(attempts, format!("{}\n", 512 * MIB));
}

#[test]
fn a_declared_memory_overrun_ends_the_command_without_a_retry() {
    if crate::common::guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = super::sample();
    assert_eq!(estimated(&sample, "512MiB", "true").0, 0);
    let body = r#"printf '%s\n' "$FASTGATE_LEASE_MEMORY" >> attempts
exec python3 -c 'data = bytearray(640 * 1024 * 1024); print(len(data))'"#;
    let (code, stopped) = estimated(&sample, "512MiB", body);
    assert_eq!(code, 3, "{stopped}");
    let attempts = std::fs::read_to_string(sample.dir.path().join("attempts")).unwrap();
    assert_eq!(attempts, format!("{}\n", 512 * MIB));
}
