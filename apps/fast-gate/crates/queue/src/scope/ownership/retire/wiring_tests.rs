use super::*;
use std::fs::{self, File};
use std::os::unix::fs::PermissionsExt;
use std::process::Command;

const MODE: &str = "FG_TEST_PINNED_STOP_CONFLICT";
const INVOCATION: &str = "123456789abcdef0123456789abcdef0";

#[test]
fn a_cancelled_pinned_wait_requests_stop_once() {
    assert_one_stop("cancelled");
}

#[test]
fn a_nonwaiting_pinned_stop_requests_stop_once() {
    assert_one_stop("nonwaiting");
}

fn assert_one_stop(mode: &str) {
    let root = tempfile::tempdir().expect("fixture");
    let dir = root.path();
    fs::create_dir(dir.join("owned")).expect("linked original cgroup");
    let shim = dir.join("busctl");
    fs::write(
        &shim,
        r#"#!/bin/sh
case "$*" in
    *"org.freedesktop.systemd1.Manager GetUnitByInvocationID ay 16 "*)
        printf '%s\n' '{"type":"o","data":["/org/freedesktop/systemd1/unit/invocation/123456789abcdef0123456789abcdef0"]}'
        ;;
    *"org.freedesktop.systemd1.Unit Kill si all 9") ;;
    *"org.freedesktop.systemd1.Unit Stop s fail")
        printf 'stop\n' >> stops
        printf '%s\n' "Call failed: Transaction for app-parent.slice/stop is destructive (app-parent-child.slice has 'start' job queued, but 'stop' is included in transaction)." >&2
        exit 1
        ;;
    *) exit 2 ;;
esac
"#,
    )
    .expect("scripted manager");
    fs::set_permissions(shim, fs::Permissions::from_mode(0o700)).expect("executable shim");
    let output = Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            concat!(module_path!(), "::child").trim_start_matches("fast_gate_queue::"),
        ])
        .current_dir(dir)
        .env("PATH", dir)
        .env(MODE, mode)
        .output()
        .expect("run the real pinned stop in a private environment");
    assert!(
        output.status.success(),
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read_to_string(dir.join("stops")).expect("the shim received Stop"),
        "stop\n"
    );
}

#[test]
fn child() {
    let Ok(mode) = std::env::var(MODE) else {
        return;
    };
    let (wait, cancelled) = match mode.as_str() {
        "cancelled" => (true, true),
        "nonwaiting" => (false, false),
        _ => panic!("unknown fixture mode {mode}"),
    };
    let pin = File::open("owned").expect("pin original cgroup").into();
    let error = pinned_unless(
        pin,
        INVOCATION,
        Instant::now() + Duration::from_secs(8),
        wait,
        &|| cancelled,
    )
    .expect_err("a still-linked pin keeps the charge");
    assert_eq!(error.stage, RetirementStage::StopChildStarting);
    assert!(error.detail.contains("after 1 refused attempts"), "{error}");
}
