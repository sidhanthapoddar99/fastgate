//! The fake answers the real `busctl` the way the manager would.
#![cfg(target_os = "linux")]

use fastgate_fake_systemd::{Answer, FakeSystemd, Rule};
use std::process::{Command, Output};

const MANAGER: &str = "/org/freedesktop/systemd1";
const MANAGER_IFACE: &str = "org.freedesktop.systemd1.Manager";

fn busctl(fake: &FakeSystemd, args: &[&str]) -> Output {
    let mut cmd = Command::new("busctl");
    fake.point(&mut cmd).env("LC_ALL", "C").arg("--user");
    cmd.args(["--timeout=5s", "call", "org.freedesktop.systemd1"]);
    cmd.args(args).output().expect("busctl runs")
}

fn get_unit(name: &str) -> [&str; 5] {
    [MANAGER, MANAGER_IFACE, "GetUnit", "s", name]
}

#[test]
fn an_error_rule_reads_as_the_managers_refusal() {
    let fake = FakeSystemd::start(vec![Rule::on("GetUnit").answer(Answer::error(
        "org.freedesktop.systemd1.NoSuchUnit",
        "Unit fixture.slice not loaded.",
    ))])
    .expect("fake");
    let out = busctl(&fake, &get_unit("fixture.slice"));
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).trim(),
        "Call failed: Unit fixture.slice not loaded."
    );
    let calls = fake.calls_to("GetUnit");
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].first.as_deref(), Some("fixture.slice"));
    assert!(calls[0].client.is_some_and(|pid| pid > 0));
}

#[test]
fn a_path_rule_answers_with_that_object() {
    let path = "/org/freedesktop/systemd1/unit/fixture_2eslice";
    let fake = FakeSystemd::start(vec![Rule::on("GetUnit").answer(Answer::Path(path.into()))])
        .expect("fake");
    let mut cmd = Command::new("busctl");
    fake.point(&mut cmd)
        .args(["--user", "--json=short", "call", "org.freedesktop.systemd1"]);
    let out = cmd
        .args(get_unit("fixture.slice"))
        .output()
        .expect("busctl runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!(r#"{{"type":"o","data":["{path}"]}}"#)
    );
}

#[test]
fn a_dropped_call_gets_no_reply_and_no_refusal() {
    let fake = FakeSystemd::start(vec![Rule::any().answer(Answer::Drop)]).expect("fake");
    let out = busctl(&fake, &get_unit("fixture.slice"));
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("not loaded"), "{stderr}");
    assert_eq!(fake.calls().len(), 1);
}

#[test]
fn an_unnamed_call_reaches_the_real_manager() {
    if !std::path::Path::new(&format!("/run/user/{}/bus", rustix_uid())).exists() {
        return;
    }
    let fake = FakeSystemd::start(Vec::new()).expect("fake");
    let out = busctl(&fake, &get_unit("default.target"));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        r#"o "/org/freedesktop/systemd1/unit/default_2etarget""#
    );
}

fn rustix_uid() -> u32 {
    let status = std::fs::read_to_string("/proc/self/status").expect("status");
    let line = status
        .lines()
        .find_map(|l| l.strip_prefix("Uid:"))
        .expect("uid");
    line.split_whitespace()
        .next()
        .expect("uid")
        .parse()
        .expect("uid")
}
