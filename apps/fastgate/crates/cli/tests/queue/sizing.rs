use crate::common::{assert_json_exit, code, stderr};
use serde_json::Value;

const MIB: u64 = 1 << 20;

fn estimated(sample: &crate::common::Sample, cap: &str, body: &str) -> (i32, Value) {
    estimated_mode(sample, cap, body, &[])
}

fn estimated_mode(
    sample: &crate::common::Sample,
    cap: &str,
    body: &str,
    mode: &[&str],
) -> (i32, Value) {
    let mut args = vec![
        "queue",
        "exec",
        "--json",
        "--threads",
        "1",
        "--memory",
        cap,
        "--estimate",
        "workload-a",
    ];
    args.extend_from_slice(mode);
    args.extend(["--", "sh", "-ec", body]);
    let output = sample.run(&args);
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

const ALLOCATE: &str = "exec python3 -c 'data = bytearray(384 * 1024 * 1024); print(len(data))'";

#[test]
fn a_reduced_grant_that_hits_its_scope_cap_retries_once_and_learns() {
    if crate::common::guard_off() {
        return;
    }
    let sample = super::sample();
    assert_eq!(estimated(&sample, "512MiB", "true").0, 0);
    let body = format!(
        r#"printf '%s\n' "$FASTGATE_LEASE_MEMORY" >> attempts; echo "grant $FASTGATE_LEASE_MEMORY"; {ALLOCATE}"#
    );
    let (code, replayed) = estimated(&sample, "512MiB", &body);
    assert_eq!(code, 0, "{replayed}");
    assert_eq!(replayed["exec"]["memory"], 512 * MIB);
    assert!(replayed["exec"]["measured"]["peak"].as_u64().unwrap() >= 384 * MIB);
    let attempts = std::fs::read_to_string(sample.dir.path().join("attempts")).unwrap();
    assert_eq!(attempts, format!("{}\n{}\n", 256 * MIB, 512 * MIB));
    let log = std::fs::read_to_string(replayed["exec"]["output"].as_str().unwrap()).unwrap();
    assert!(log.contains(&format!("grant {}", 512 * MIB)), "{log}");
    assert!(!log.contains(&format!("grant {}", 256 * MIB)), "{log}");
    let (code, learned) = estimated(&sample, "512MiB", "true");
    assert_eq!(code, 0, "{learned}");
    assert!(learned["exec"]["memory"].as_u64().unwrap() > 384 * MIB);
}

#[test]
fn a_managed_cap_stop_reports_a_single_ceiling_replay() {
    if crate::common::guard_off() {
        return;
    }
    let sample = super::sample();
    let managed = &["--estimate-mode=managed"];
    assert_eq!(estimated_mode(&sample, "512MiB", "true", managed).0, 0);
    let (code, stopped) = estimated_mode(&sample, "512MiB", ALLOCATE, managed);
    assert_eq!(code, 3, "{stopped}");
    assert_eq!(stopped["exec"]["ended"], "retired");
    assert_eq!(stopped["exec"]["retry_memory"], 512 * MIB);
    let (code, replayed) =
        estimated_mode(&sample, "512MiB", ALLOCATE, &["--estimate-mode=ceiling"]);
    assert_eq!(code, 0, "{replayed}");
    assert_eq!(replayed["exec"]["memory"], 512 * MIB);
}

#[test]
fn warm_scope_runs_cannot_evict_the_compiling_workloads_rebuild_peak() {
    if crate::common::guard_off() {
        return;
    }
    let sample = super::sample();
    let mode = &["--estimate-mode=managed-rebuild"];
    let (code, rebuild) = estimated_mode(&sample, "512MiB", ALLOCATE, mode);
    assert_eq!(code, 0, "{rebuild}");
    assert_eq!(rebuild["exec"]["memory"], 512 * MIB);
    for _ in 0..21 {
        assert_eq!(estimated_mode(&sample, "512MiB", "true", mode).0, 0);
    }
    let (code, another) = estimated_mode(&sample, "512MiB", ALLOCATE, mode);
    assert_eq!(code, 0, "{another}");
    assert!(another["exec"]["memory"].as_u64().unwrap() > 384 * MIB);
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

#[test]
fn an_old_ctl_entry_keeps_its_ceiling_when_the_new_pin_cannot_isolate_attempts() {
    if crate::common::guard_off() {
        return;
    }
    let sample = super::sample();
    let scripts = sample.dir.path().join("scripts/gate");
    std::fs::create_dir_all(&scripts).unwrap();
    std::fs::write(scripts.join("queue-enter.sh"), "true\n").unwrap();
    let args = [
        "queue",
        "exec",
        "--json",
        "--threads",
        "1",
        "--memory",
        "512MiB",
        "--run",
        "ctl-1234AbCd",
        "--estimate",
        "old-ctl",
        "--",
        "bash",
        "scripts/gate/queue-enter.sh",
        "pending/ctl-1234AbCd",
    ];
    let first = assert_json_exit(&sample.run(&args), 0);
    let second = assert_json_exit(&sample.run(&args), 0);
    assert_eq!(first["exec"]["memory"], 512 * MIB);
    assert_eq!(second["exec"]["memory"], 512 * MIB);
}

#[test]
fn a_ceiling_overrun_exits_after_exactly_two_scope_attempts() {
    if crate::common::guard_off() {
        return;
    }
    let sample = super::sample();
    assert_eq!(estimated(&sample, "512MiB", "true").0, 0);
    let body = r#"printf '%s\n' "$FASTGATE_LEASE_MEMORY" >> attempts
exec python3 -c 'data = bytearray(640 * 1024 * 1024); print(len(data))'"#;
    let (code, stopped) = estimated(&sample, "512MiB", body);
    assert_eq!(code, 3, "{stopped}");
    assert_eq!(stopped["exec"]["retried"], true);
    let attempts = std::fs::read_to_string(sample.dir.path().join("attempts")).unwrap();
    assert_eq!(attempts, format!("{}\n{}\n", 256 * MIB, 512 * MIB));
}

#[test]
fn a_terminal_user_receives_only_the_replays_payload_output() {
    if crate::common::guard_off() {
        return;
    }
    let sample = super::sample();
    assert_eq!(estimated(&sample, "512MiB", "true").0, 0);
    let body = format!(
        r#"echo "stdout-$FASTGATE_LEASE_MEMORY"
echo "stderr-$FASTGATE_LEASE_MEMORY" >&2
{ALLOCATE}"#
    );
    let output = sample.run(&[
        "queue",
        "exec",
        "--threads",
        "1",
        "--memory",
        "512MiB",
        "--estimate",
        "workload-a",
        "--",
        "sh",
        "-ec",
        &body,
    ]);
    assert_eq!(code(&output), 0, "{}", stderr(&output));
    let stdout = crate::common::stdout(&output);
    let stderr = stderr(&output);
    assert!(stdout.contains("stdout-536870912"), "{stdout}");
    assert!(stderr.contains("stderr-536870912"), "{stderr}");
    assert!(!stdout.contains("stdout-268435456"), "{stdout}");
    assert!(!stderr.contains("stderr-268435456"), "{stderr}");
}
