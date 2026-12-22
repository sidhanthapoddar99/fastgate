use super::*;
use crate::isolation::ownership::description;
use crate::isolation::systemd::cgroup::manager::{self, user_command};
use crate::isolation::systemd::cgroup::transient;
use fastgate_fake_systemd::{Answer, FakeSystemd, Rule};
use std::time::{Duration, Instant};

fn slice(run: &str) -> Slice {
    Slice::for_run(&fastgate_base::RunId::new(run).expect("run ID"))
}

#[test]
fn a_question_without_an_answer_settles_nothing() {
    const CHILD: &str = "FG_TEST_UNANSWERED_SETTLE";
    if std::env::var_os(CHILD).is_some() {
        let settled = slice("settle-fixture").settle_submission(&description("r1+1.ack"));
        let why = settled.expect_err("no answer proves nothing");
        assert!(why.contains("did not say whether it holds"), "{why}");
        return;
    }
    let timed_out = Answer::error("org.freedesktop.DBus.Error.NoReply", "Connection timed out");
    for answer in [Answer::Drop, timed_out] {
        let bus = FakeSystemd::start(vec![Rule::any().answer(answer)]).expect("fake bus");
        let name = "a_question_without_an_answer_settles_nothing";
        let output = bus
            .point(&mut crate::rerun::again(module_path!(), name))
            .env(CHILD, "1")
            .output()
            .expect("settle through a manager that does not say");
        crate::rerun::passed(&output, name);
        assert_eq!(bus.calls_to("GetUnit").len(), 1);
    }
}

#[test]
fn a_held_name_is_settled_unless_this_launch_is_queued_on_it() {
    let slice = slice("settle-fixture");
    let claim = description("r1+1.ack");
    let queued = "LoadState=loaded\nActiveState=inactive\nJob=42";
    let inactive = "LoadState=loaded\nActiveState=inactive\nJob=";
    let gone = "LoadState=not-found\nActiveState=inactive\nJob=";
    for (owner, state, settles) in [
        (claim.as_str(), inactive, true),
        (&claim, queued, false),
        ("another owner", inactive, true),
        ("another owner", queued, true),
        (&slice.name, gone, true),
    ] {
        let unit = format!(
            "Description={owner}\n{state}\nControlGroup=\nControlGroupId=0\nInvocationID=\n"
        );
        let settled = slice.settle_held(&claim, &unit);
        assert_eq!(settled == Ok(None), settles, "{unit}{settled:?}");
    }
    assert!(slice.settle_held(&claim, "").is_err(), "no owner was read");
}

/// Making any unit of a nested name would start the enclosing run's slice too.
#[test]
fn real_systemd_settles_an_absent_nested_slice_and_starts_no_parent() {
    if !manager::available() {
        return;
    }
    let parent = slice("real-settle-parent");
    let child = slice("real-settle-child");
    let own = child.name.rsplit('-').next().expect("its own part");
    let name = format!("{}-{own}", parent.name.trim_end_matches(".slice"));
    let nested = Slice::from_dir(&parent.dir.join(name)).expect("nested slice");
    let settled = nested.settle_submission(&description("real-settle-child+1.ack"));
    assert_eq!(settled, Ok(None));
    assert_eq!(held(&parent.name), Ok(false), "{}", parent.name);
    assert!(!parent.dir.exists());
}

fn held(unit: &str) -> Result<bool, String> {
    bus::holds(unit, client::deadline())
}

/// Units this test leaves in the user manager, stopped and forgotten however it ends.
struct Units([String; 4]);

impl Drop for Units {
    fn drop(&mut self) {
        for action in ["stop", "reset-failed"] {
            let _ = user_command("systemctl")
                .args(["--user", "--quiet", action, "--"])
                .args(&self.0)
                .stderr(std::process::Stdio::null())
                .status();
        }
    }
}

/// Starts a transient unit the way a launch does, and returns how the client ended.
fn start(unit: &str, description: &str) -> (std::process::ExitStatus, Vec<u8>) {
    let properties = [["Description", "s", description]];
    transient::submit(
        user_command("busctl"),
        client::deadline(),
        unit,
        &properties,
    )
    .expect("busctl ran")
}

fn service(unit: &str, after: &str, script: &str) {
    let queued = user_command("systemd-run")
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .args(["--user", "--quiet", "--no-block", "--unit", unit])
        .args(["--property=Type=oneshot", "--property=TimeoutStartSec=60s"])
        .arg(format!("--property=After={after}"))
        .args(["--", "/bin/sh", "-c", script])
        .status()
        .expect("systemd-run ran");
    assert!(queued.success(), "{unit} was not queued");
}

fn show(unit: &str) -> String {
    super::super::super::oom::properties(unit, &["Description", "LoadState", "ActiveState", "Job"])
        .expect("read the unit")
}

fn await_state(unit: &str, state: &str) {
    let end = Instant::now() + Duration::from_secs(10);
    while property(&show(unit), "ActiveState") != Some(state) {
        assert!(Instant::now() < end, "{unit}: {}", show(unit));
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Settling rests on this: an accepted start holds its name whatever state it is in.
#[test]
fn real_systemd_holds_the_name_of_a_queued_loaded_or_failed_unit() {
    if !manager::available() {
        return;
    }
    let id = std::process::id();
    let units = Units(
        [
            "queued.service",
            "loaded.slice",
            "failed.service",
            "holder.service",
        ]
        .map(|name| format!("fgtest{id}{name}")),
    );
    let [queued, loaded, failed, holder] = &units.0;
    service(holder, "", "exec sleep 50");
    await_state(holder, "activating");
    service(queued, holder, "true");
    assert_ne!(property(&show(queued), "Job"), Some(""), "{queued}");
    service(failed, "", "exit 1");
    await_state(failed, "failed");
    assert!(start(loaded, "first").0.success());
    await_state(loaded, "active");

    for unit in [queued, loaded, failed] {
        assert_eq!(held(unit), Ok(true), "{unit}: {}", show(unit));
    }
    assert_eq!(held("fgtest-never-started.slice"), Ok(false));
}
