use super::*;
use crate::isolation::handle::Swept;
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::time::Duration;

/// Whether `pid` runs: it exists and is no zombie.
fn runs(pid: u32) -> bool {
    task_of(pid).is_ok_and(|task| task.is_some_and(|task| !task.zombie))
}

/// A process group whose leader has exited and been reaped, with one `sleep` left in it: what a
/// launcher killed with SIGKILL leaves. Gives the leader's ID and start, and the member's ID.
fn orphaned_group(dir: &Path) -> (u32, u64, u32) {
    let file = dir.join("member");
    let mut leader = Command::new("/bin/sh");
    leader
        .args(["-c", "sleep 30 & echo $! > \"$1\"", "orphan"])
        .arg(&file)
        .process_group(0);
    let mut leader = fastgate_base::reaper::spawn(&mut leader).expect("the leader");
    let pid = leader.id();
    let start = task_of(pid)
        .expect("read")
        .map(|task| task.started)
        .expect("it has not been reaped");
    assert!(leader.wait().expect("it exits").success());
    let mut member = None;
    assert!(crate::isolation::poll::wait(Duration::from_secs(5), || {
        member = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.trim().parse().ok());
        member.is_some()
    }));
    (pid, start, member.expect("the member's ID"))
}

#[test]
fn an_orphaned_group_is_swept_and_no_process_outside_it_is() {
    let dir = tempfile::tempdir().expect("scratch");
    let (leader, start, member) = orphaned_group(dir.path());
    let mut outside =
        fastgate_base::reaper::spawn(Command::new("sleep").arg("30").process_group(0))
            .expect("a bystander in a group of its own");
    assert!(runs(member));
    assert_eq!(sweep(leader, start), Ok(Swept::Sent));
    assert!(
        crate::isolation::poll::wait(Duration::from_secs(5), || !runs(member)),
        "the member ended"
    );
    assert_eq!(
        outside.try_wait().expect("asked"),
        None,
        "the bystander runs on"
    );
    let _ = outside.kill();
    let _ = outside.wait();
    assert!(crate::isolation::poll::wait(Duration::from_secs(5), || {
        matches!(sweep(leader, start), Ok(Swept::Gone(_)))
    }));
}

#[test]
fn a_group_whose_leader_runs_or_has_no_start_is_never_swept() {
    let mut leader = fastgate_base::reaper::spawn(Command::new("sleep").arg("30").process_group(0))
        .expect("a live leader");
    let pid = leader.id();
    let start = task_of(pid).expect("read").expect("it runs").started;
    let refused = sweep(pid, start).expect_err("its leader runs");
    assert!(refused.contains("still runs"), "{refused}");
    assert!(sweep(pid, 0).is_err(), "no start time proves nothing");
    assert_eq!(
        leader.try_wait().expect("asked"),
        None,
        "it was not touched"
    );
    let _ = leader.kill();
    let _ = leader.wait();
}
