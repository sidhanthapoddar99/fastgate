//! The hook as its lease's scope payload: its log and findings, the gate's interrupt, its time
//! limit, its time, and the proof that its tree retired before the result.

mod fixture;

use fastgate_queue::launch::Interrupt;
use fixture::{Fixture, gone, hook_output, serial};
use std::fs;
use std::time::Duration;

const HOOK: &str = r#"gate-check = ["sh", "check.sh"]"#;

/// The test binary stands in for fastgate's launcher when the fixture starts it as one.
#[test]
fn launcher() {
    fixture::dispatch();
}

#[test]
fn the_payload_keeps_the_full_log_and_the_last_finding() {
    let _serial = serial();
    let f = Fixture::new(HOOK);
    f.write(
        "check.sh",
        "printf 'head\\n'; head -c 300000 /dev/zero | tr '\\000' x; printf '\\nlast decisive finding\\n' >&2; exit 1\n",
    );
    let ran = f.run(&quiet(), None);
    assert_eq!(ran.outcome.exit_code(true), 1);
    let fields = ran.outcome.parts().1;
    let log = fs::read_to_string(fields["hook_log"].as_str().expect("hook log path")).unwrap();
    assert_eq!(
        hook_output(&log),
        format!("head\n{}\nlast decisive finding\n", "x".repeat(300_000))
    );
    let diagnostics = format!("{:?}", ran.outcome.all_diagnostics(true));
    assert!(diagnostics.contains("FG8010"), "{diagnostics}");
    assert!(diagnostics.contains("last decisive finding"));
    assert!(diagnostics.contains(&format!("{} bytes omitted", log.len() - 4000)));
}

#[test]
fn the_payload_redacts_a_credential_split_between_streams() {
    let _serial = serial();
    let f = Fixture::new(r#"gate-check = ["sh", "check.sh", "--token=synthetic-gate-credential"]"#);
    f.write(
        "check.sh",
        "value=${1#*=}; printf '%s' \"${value%-credential}\"; printf '%s\\n' '-credential' >&2; exit 1\n",
    );
    let ran = f.run(&quiet(), None);
    assert_eq!(ran.outcome.exit_code(true), 1);
    let fields = ran.outcome.parts().1;
    let log = fs::read_to_string(fields["hook_log"].as_str().expect("hook log path")).unwrap();
    assert_eq!(hook_output(&log), "[redacted]\n");
    let diagnostics = format!("{:?}", ran.outcome.all_diagnostics(true));
    assert!(diagnostics.contains("[redacted]"), "{diagnostics}");
    assert!(!diagnostics.contains("synthetic-gate-credential"));
}

#[test]
fn the_payload_charges_its_temporary_files_and_retires_the_claim() {
    let _serial = serial();
    let f = Fixture::new(HOOK);
    f.write(
        "check.sh",
        "printf '%s' \"$FG_TEMP_CONTROL\" > claim; head -c 2097152 /dev/zero > \"$TMPDIR/fixture\"; exec sleep 60\n",
    );
    let ran = f.run(&quiet(), None);
    assert_eq!(ran.outcome.exit_code(true), 3);
    let diagnostics = format!("{:?}", ran.outcome.all_diagnostics(true));
    assert!(
        diagnostics.contains("TMPDIR memory cap exceeded"),
        "{diagnostics}"
    );
    let claim = fs::read_to_string(f.root().join("claim")).unwrap();
    assert!(!claim.is_empty());
    assert!(
        !std::path::Path::new(&claim).exists(),
        "claim still live: {claim}"
    );
}

#[test]
fn an_interrupt_during_the_payload_exits_130_with_its_finding() {
    let _serial = serial();
    let f = Fixture::new(HOOK);
    f.write(
        "check.sh",
        "printf 'stopping\\n' >&2; printf '%s\\n' \"$$\" > started; exec sleep 60\n",
    );
    let interrupt = Interrupt::catch().expect("catch the gate's interrupt");
    let (ran, hook) = std::thread::scope(|scope| {
        let hook = scope.spawn(|| {
            let pin = f.pin_written("started");
            let me = rustix::process::getpid();
            rustix::process::kill_process(me, rustix::process::Signal::INT).expect("interrupt");
            pin
        });
        let ran = f.run(&interrupt, None);
        (ran, hook.join().expect("the hook started"))
    });
    assert_eq!(ran.outcome.exit_code(true), 130);
    let diagnostics = format!("{:?}", ran.outcome.all_diagnostics(true));
    assert!(diagnostics.contains("FG8005"), "{diagnostics}");
    assert!(diagnostics.contains("stopping"), "{diagnostics}");
    assert!(!diagnostics.contains("FG1999"), "{diagnostics}");
    assert!(gone(&hook), "the hook retired before the result");
    assert!(ran.elapsed < Duration::from_secs(30), "{:?}", ran.elapsed);
}

#[test]
fn a_payload_past_its_time_limit_exits_3_with_the_timeout_finding() {
    let _serial = serial();
    let f = Fixture::new(HOOK);
    f.write(
        "check.sh",
        "printf 'slow\\n'; printf '%s\\n' \"$$\" > started; exec sleep 60\n",
    );
    let limit = Duration::from_secs(3);
    let (ran, hook) = std::thread::scope(|scope| {
        let hook = scope.spawn(|| f.pin_written("started"));
        let ran = f.run(&quiet(), Some(limit));
        (ran, hook.join().expect("the hook started"))
    });
    assert_eq!(ran.outcome.exit_code(true), 3);
    let diagnostics = format!("{:?}", ran.outcome.all_diagnostics(true));
    assert!(diagnostics.contains("FG8011"), "{diagnostics}");
    assert!(diagnostics.contains("Timeout(3s)"), "{diagnostics}");
    assert!(diagnostics.contains("slow"), "{diagnostics}");
    assert!(gone(&hook), "the hook retired before the result");
    assert!(ran.elapsed >= limit, "{:?}", ran.elapsed);
    assert!(
        ran.elapsed < limit + Duration::from_secs(30),
        "{:?}",
        ran.elapsed
    );
}

#[test]
fn a_process_the_hook_leaves_behind_is_retired_before_the_result() {
    let _serial = serial();
    let f = Fixture::new(HOOK);
    f.write(
        "check.sh",
        "sleep 60 & printf '%s\\n' \"$!\" > child; sleep 0.05; exit 0\n",
    );
    let (ran, child) = std::thread::scope(|scope| {
        let child = scope.spawn(|| f.pin_written("child"));
        let ran = f.run(&quiet(), None);
        (ran, child.join().expect("the hook left a child"))
    });
    assert!(gone(&child), "the left process retired before the result");
    assert_eq!(ran.outcome.exit_code(true), 3);
    let diagnostics = format!("{:?}", ran.outcome.all_diagnostics(true));
    assert!(diagnostics.contains("FG8011"), "{diagnostics}");
    assert!(
        diagnostics.contains("survived the launcher"),
        "{diagnostics}"
    );
    let body = ran.outcome.parts().1["hook_body_ms"]
        .as_u64()
        .expect("hook_body_ms");
    assert!(body >= 50, "the hook's exit was observed after {body} ms");
    assert!(
        u128::from(body) + 1000 < ran.elapsed.as_millis(),
        "body {body} ms, rung {:?}",
        ran.elapsed
    );
}

#[test]
fn a_descendant_outliving_the_hook_grace_cannot_supply_a_pass() {
    let _serial = serial();
    let f = Fixture::new(HOOK);
    f.write(
        "check.sh",
        "sleep 2.7 & printf '%s\\n' \"$!\" > child; exit 0\n",
    );
    let (ran, child) = std::thread::scope(|scope| {
        let child = scope.spawn(|| f.pin_written("child"));
        let ran = f.run(&quiet(), None);
        (ran, child.join().expect("the hook left a child"))
    });
    assert!(gone(&child), "the child retired before the result");
    let diagnostics = format!("{:?}", ran.outcome.all_diagnostics(true));
    assert_eq!(ran.outcome.exit_code(true), 3, "{diagnostics}");
    assert!(
        diagnostics.contains("survived the launcher"),
        "{diagnostics}"
    );
}

#[test]
fn a_hook_that_exits_in_time_keeps_its_descendants_retirement_grace() {
    let _serial = serial();
    let f = Fixture::new(HOOK);
    f.write(
        "check.sh",
        "sleep 2; (sleep 1.6; printf 'child finished\\n') & exit 0\n",
    );
    let ran = f.run(&quiet(), Some(Duration::from_secs(3)));
    let diagnostics = format!("{:?}", ran.outcome.all_diagnostics(true));
    assert_eq!(ran.outcome.exit_code(true), 0, "{diagnostics}");
    let log = ran.outcome.parts().1["hook_log"]
        .as_str()
        .expect("hook log path");
    assert!(fs::read_to_string(log).unwrap().contains("child finished"));
}

#[test]
fn a_passing_payload_reports_its_time_its_folder_and_the_gates_variables() {
    let _serial = serial();
    let f = Fixture::new(HOOK);
    f.write(
        "check.sh",
        "sleep 0.3; cat /proc/self/cgroup > cgroup; printf '%s %s %s %s\\n' \"$FASTGATE_GATE_MODE\" \"$FASTGATE_GATE_BASE\" \"$_FASTGATE_REDACT_OUTPUT\" \"$PWD\" > seen\n",
    );
    let ran = f.run(&quiet(), None);
    assert_eq!(ran.outcome.exit_code(true), 0, "{:?}", ran.outcome);
    let seen = fs::read_to_string(f.root().join("seen")).unwrap();
    assert_eq!(seen, format!("changed HEAD 1 {}\n", f.root().display()));
    let own = fs::read_to_string("/proc/self/cgroup").unwrap();
    let hook = fs::read_to_string(f.root().join("cgroup")).unwrap();
    assert_ne!(hook, own, "the hook runs in its lease's own scope");
    let fields = ran.outcome.parts().1;
    assert!(fields["hook_log"].is_string());
    let body = fields["hook_body_ms"].as_u64().expect("hook_body_ms");
    assert!(body >= 300, "{body}");
    assert!(u128::from(body) <= ran.elapsed.as_millis(), "{body}");
}

#[test]
fn a_project_without_a_hook_starts_nothing() {
    let _serial = serial();
    let f = Fixture::new("");
    let ran = f.run(&quiet(), None);
    assert_eq!(ran.outcome.exit_code(true), 0);
    assert!(ran.outcome.parts().1.get("hook_log").is_none());
    assert!(!f.launched(&ran.run));
}

/// An interrupt nothing signals.
fn quiet() -> Interrupt {
    Interrupt::catch().expect("catch the gate's interrupt")
}
