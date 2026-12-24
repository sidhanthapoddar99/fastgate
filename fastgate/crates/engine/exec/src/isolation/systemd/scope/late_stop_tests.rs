//! A Stop that reaches systemd after its slice ended. systemd refuses it, because it knows the unit
//! no longer. Only the pinned cgroup tells that from a refusal while the slice is still there.

use super::*;
use fastgate_fake_systemd::{Answer, FakeSystemd, Rule, end_unit};
use std::process::Command;
use std::time::Duration;

/// The child's folder, where it writes the name of its run's slice.
const CHILD: &str = "FG_TEST_LATE_STOP";
const UNKNOWN: &str =
    "No unit with the specified invocation ID 0123456789abcdef0123456789abcdef known.";

/// A run's slice with one target's, each stopped once within `limit`: what the target's stop and the
/// run's said.
fn stops(folder: &Path, limit: Duration) -> [Result<(), String>; 2] {
    let id = format!("late-stop-{}", std::process::id());
    let start = client::default_deadline();
    let run = RunSlice::start_until(&id, None, start, |_| Ok(())).expect("a run's slice");
    std::fs::write(folder.join("unit"), &run.name).expect("name the slice");
    let target = run.target(0);
    target.prepare(start).expect("the target's slice");
    let ended = target.kill_until(Instant::now() + limit);
    [
        ended.map(drop).map_err(|e| e.to_string()),
        run.stop_until(Instant::now() + limit),
    ]
}

/// Runs test `name` again as the child whose manager is `bus`, and returns its folder.
fn child(bus: &FakeSystemd, name: &str) -> tempfile::TempDir {
    let folder = tempfile::tempdir().expect("folder");
    let output = bus
        .point(&mut crate::rerun::again(module_path!(), name))
        .env(CHILD, folder.path())
        .output()
        .expect("run the child");
    crate::rerun::passed(&output, name);
    folder
}

#[test]
fn a_stop_that_comes_after_its_slice_ended_is_no_fault() {
    if let Some(folder) = std::env::var_os(CHILD) {
        let limit = Duration::from_secs(30);
        assert_eq!(stops(Path::new(&folder), limit), [Ok(()), Ok(())]);
        return;
    }
    let bus = FakeSystemd::start(vec![Rule::on("Stop").before(end_unit)]).expect("fake bus");
    child(&bus, "a_stop_that_comes_after_its_slice_ended_is_no_fault");
    assert_eq!(bus.calls_to("Stop").len(), 2, "{:?}", bus.calls());
}

/// The caller's time leaves room for a look after a Stop that waited in vain for its answer.
#[test]
fn a_stop_without_an_answer_whose_slice_ended_is_no_fault() {
    if let Some(folder) = std::env::var_os(CHILD) {
        let limit = Duration::from_secs(4);
        assert_eq!(stops(Path::new(&folder), limit), [Ok(()), Ok(())]);
        return;
    }
    let silent = Rule::on("Stop").before(end_unit).answer(Answer::Hang);
    let bus = FakeSystemd::start(vec![silent]).expect("fake bus");
    child(
        &bus,
        "a_stop_without_an_answer_whose_slice_ended_is_no_fault",
    );
    assert_eq!(bus.calls_to("Stop").len(), 2, "{:?}", bus.calls());
}

/// The same refusal proves nothing for a run's slice while the cgroup is there. A target has ended
/// when no process is left in its slice.
#[test]
fn an_unknown_unit_whose_cgroup_is_still_there_is_not_stopped() {
    if let Some(folder) = std::env::var_os(CHILD) {
        let [target, run] = stops(Path::new(&folder), Duration::from_secs(30));
        assert_eq!(target, Ok(()));
        let why = run.expect_err("the slice is still there");
        assert!(why.contains(UNKNOWN), "{why}");
        return;
    }
    let refused = Answer::error("org.freedesktop.systemd1.NoUnitForInvocationID", UNKNOWN);
    let bus = FakeSystemd::start(vec![Rule::on("Stop").answer(refused)]).expect("fake bus");
    let folder = child(
        &bus,
        "an_unknown_unit_whose_cgroup_is_still_there_is_not_stopped",
    );
    let unit = std::fs::read_to_string(folder.path().join("unit")).expect("the slice's name");
    let stopped = Command::new("systemctl")
        .args(["--user", "stop", "--", &unit])
        .status()
        .expect("systemctl runs");
    assert!(stopped.success(), "stop {unit}");
}
