use super::tree::tree;
use super::*;
use crate::isolation::handle::{Presence, Swept};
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
    let ledger = dir.path().join("members.json");
    assert_eq!(sweep(leader, start, Some(&ledger)), Ok(Swept::Sent));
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
        matches!(sweep(leader, start, Some(&ledger)), Ok(Swept::Gone(_)))
    }));
}

#[test]
fn a_group_whose_leader_runs_or_has_no_start_is_never_swept() {
    let mut leader = fastgate_base::reaper::spawn(Command::new("sleep").arg("30").process_group(0))
        .expect("a live leader");
    let pid = leader.id();
    let start = task_of(pid).expect("read").expect("it runs").started;
    let ledger = Path::new("/nonexistent/members.json");
    let refused = sweep(pid, start, Some(ledger)).expect_err("its leader runs");
    assert!(refused.contains("still runs"), "{refused}");
    assert!(
        sweep(pid, 0, Some(ledger)).is_err(),
        "no start time proves nothing"
    );
    assert_eq!(
        leader.try_wait().expect("asked"),
        None,
        "it was not touched"
    );
    let _ = leader.kill();
    let _ = leader.wait();
}

/// A process group whose leader has exited and been reaped, after it ran `script` with a file to
/// name a process in. Gives the leader's ID and start, and the named process's ID.
fn dead_leader(dir: &Path, script: &str) -> (u32, u64, u32) {
    let file = dir.join("named");
    let mut leader = Command::new("/bin/sh");
    leader
        .args(["-c", script, "leader"])
        .arg(&file)
        .process_group(0);
    let mut leader = fastgate_base::reaper::spawn(&mut leader).expect("the leader");
    let pid = leader.id();
    let start = task_of(pid).expect("read").expect("not reaped").started;
    let mut named = None;
    assert!(crate::isolation::poll::wait(Duration::from_secs(5), || {
        named = std::fs::read_to_string(&file)
            .ok()
            .and_then(|text| text.trim().parse().ok());
        named.is_some()
    }));
    assert!(leader.wait().expect("it exits").success());
    (pid, start, named.expect("the named process"))
}

/// A process in a session of its own, whose parent still runs in the dead leader's group, is
/// found through that parent, so the group's presence holds and its sweep ends both.
#[test]
fn a_member_in_a_session_of_its_own_is_swept_through_its_parent() {
    let dir = tempfile::tempdir().expect("scratch");
    let script = "(setsid sleep 30 & echo $! > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"; exec sleep 30) &";
    let (leader, start, leaf) = dead_leader(dir.path(), script);
    let ledger = dir.path().join("members.json");
    assert!(runs(leaf));
    let found = tree(leader, start, &BTreeMap::new()).expect("the tree");
    assert!(found.contains_key(&leaf), "{found:?}");
    assert_eq!(presence(leader, start, Some(&ledger)), Presence::Present);
    assert_eq!(sweep(leader, start, Some(&ledger)), Ok(Swept::Sent));
    assert!(
        crate::isolation::poll::wait(Duration::from_secs(5), || !runs(leaf)),
        "the leaf ended"
    );
    assert!(crate::isolation::poll::wait(Duration::from_secs(5), || {
        presence(leader, start, Some(&ledger)) == Presence::Absent
    }));
}

/// A process that left the group and whose parent died is no longer the group's or any member's
/// descendant: only the ledger names it. With the ledger its unit stays present until the sweep
/// ends it; without one the empty group is all that can be told.
#[test]
fn a_member_whose_parents_died_is_found_only_through_the_ledger() {
    let dir = tempfile::tempdir().expect("scratch");
    let script = "setsid sleep 30 & echo $! > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"";
    let (leader, start, leaf) = dead_leader(dir.path(), script);
    assert!(runs(leaf));
    let ledger = dir.path().join("members.json");
    assert_eq!(presence(leader, start, Some(&ledger)), Presence::Absent);
    let born = task_of(leaf).expect("read").expect("it runs").started;
    let boot = fastgate_base::process::linux::boot_id().expect("boot ID");
    let written = serde_json::json!({"boot_id": boot, "members": {leaf.to_string(): born}});
    std::fs::write(&ledger, written.to_string()).expect("the ledger");
    assert_eq!(presence(leader, start, None), Presence::Absent);
    assert_eq!(presence(leader, start, Some(&ledger)), Presence::Present);
    std::fs::write(&ledger, "{").expect("a torn ledger");
    assert!(matches!(
        presence(leader, start, Some(&ledger)),
        Presence::Unknown(_)
    ));
    std::fs::write(&ledger, written.to_string()).expect("the ledger");
    assert_eq!(sweep(leader, start, Some(&ledger)), Ok(Swept::Sent));
    assert!(
        crate::isolation::poll::wait(Duration::from_secs(5), || !runs(leaf)),
        "the leaf ended"
    );
    assert!(crate::isolation::poll::wait(Duration::from_secs(5), || {
        presence(leader, start, Some(&ledger)) == Presence::Absent
    }));
    assert!(crate::isolation::poll::wait(Duration::from_secs(5), || {
        matches!(sweep(leader, start, Some(&ledger)), Ok(Swept::Gone(_)))
    }));
}

/// A ledger names a process only under the start it recorded: a process ID now held by another
/// process is not the run's.
#[test]
fn a_ledger_entry_under_another_start_names_nobody() {
    let me = std::process::id();
    let born = task_of(me).expect("read").expect("it runs").started;
    let known = BTreeMap::from([(me, born + 1)]);
    let found = tree(u32::MAX >> 2, 1, &known).expect("the tree");
    assert!(!found.contains_key(&me), "{found:?}");
    let known = BTreeMap::from([(me, born)]);
    let found = tree(u32::MAX >> 2, 1, &known).expect("the tree");
    assert!(found.contains_key(&me), "{found:?}");
}
