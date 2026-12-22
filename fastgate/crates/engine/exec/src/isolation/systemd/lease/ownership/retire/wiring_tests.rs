use super::*;
use crate::rerun;
use fastgate_fake_systemd::{Answer, FakeSystemd, Rule};
use std::fs::{self, File};

const MODE: &str = "FG_TEST_PINNED_STOP_CONFLICT";
const INVOCATION: &str = "123456789abcdef0123456789abcdef0";
const OBJECT: &str = "/org/freedesktop/systemd1/unit/_3123456789abcdef0123456789abcdef0";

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
    rerun::host_client(dir, "busctl");
    let bus = FakeSystemd::start(vec![
        Rule::on("Kill")
            .and(|call| call.path == OBJECT && call.args == r#"("all", 9)"#)
            .answer(Answer::Empty),
        Rule::on("Stop")
            .and(|call| call.path == OBJECT && call.first.as_deref() == Some("fail"))
            .answer(Answer::error(
                "org.freedesktop.systemd1.TransactionIsDestructive",
                "Transaction for app-parent.slice/stop is destructive (app-parent-child.slice has \
                 'start' job queued, but 'stop' is included in transaction).",
            )),
        Rule::any().answer(Answer::error(
            "org.freedesktop.DBus.Error.AccessDenied",
            "the fixture does not expect this call",
        )),
    ])
    .expect("fake systemd bus");
    let output = bus
        .point(&mut rerun::scripted(module_path!(), "child", dir))
        .env(MODE, mode)
        .output()
        .expect("run the real pinned stop in a private environment");
    rerun::passed(&output, mode);
    assert_eq!(bus.calls_to("Stop").len(), 1, "{:?}", bus.calls());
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
