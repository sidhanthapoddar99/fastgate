use super::tree::tree;
use super::*;
use crate::isolation::group::ledger;
use crate::isolation::handle::{Presence, Swept};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// Whether `pid` runs: it exists and is no zombie.
fn runs(pid: u32) -> bool {
    task_of(pid).is_ok_and(|task| task.is_some_and(|task| !task.zombie))
}

/// A process group whose leader has exited and been reaped, after it ran `script` with a file to
/// name a process in: what a launcher killed with SIGKILL leaves. Gives the leader's ID and start,
/// and the named process's ID.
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
    assert!(crate::isolation::poll::wait(
        Duration::from_secs(30),
        || {
            named = std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| text.trim().parse().ok());
            named.is_some()
        }
    ));
    assert!(leader.wait().expect("it exits").success());
    (pid, start, named.expect("the named process"))
}

/// Writes at `ledger` what the witness of the launcher `leader`, born at `start`, writes: itself,
/// and the live `named` processes by ID and start.
fn write_ledger(ledger: &Path, (leader, start): (u32, u64), named: &[u32]) {
    let boot = fastgate_base::process::linux::boot_id().expect("boot ID");
    let members: Vec<_> = named
        .iter()
        .map(|&pid| {
            let born = task_of(pid).expect("read").expect("it runs").started;
            serde_json::json!({"pid": pid, "ticks": born})
        })
        .collect();
    let written = serde_json::json!({
        "boot_id": boot,
        "launcher": {"pid": leader, "ticks": start},
        "members": members,
    });
    std::fs::write(ledger, written.to_string()).expect("the ledger");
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

// Only the new session leader can report that it has left its parent's group.
const NEW_SESSION: &str =
    r#"setsid sh -c 'echo $$ > "$1.tmp"; mv "$1.tmp" "$1"; exec sleep 30' leaf "$1" &"#;

/// A process in a session of its own, whose parent still runs in the dead leader's group, is
/// found through that parent, so the group's presence holds and its sweep ends both.
#[test]
fn a_member_in_a_session_of_its_own_is_swept_through_its_parent() {
    let dir = tempfile::tempdir().expect("scratch");
    let script = format!("({NEW_SESSION} exec sleep 30) &");
    let (leader, start, leaf) = dead_leader(dir.path(), &script);
    let ledger = dir.path().join("members.json");
    assert!(runs(leaf));
    // The ledger names what the launcher saw: the leaf and its parent, which is still in the
    // group, so it binds the group to the launcher.
    let parent = task_of(leaf).expect("read").expect("it runs").parent;
    write_ledger(&ledger, (leader, start), &[leaf, parent]);
    let known = ledger::read(&ledger).expect("the ledger");
    let found = tree(leader, start, &known).expect("the tree");
    assert!(found.contains_key(&leaf), "{found:?}");
    assert_eq!(presence(leader, start, Some(&ledger)), Presence::Present);
    assert_eq!(sweep(leader, start, Some(&ledger)), Ok(Swept::Sent));
    assert!(
        crate::isolation::poll::wait(Duration::from_secs(30), || !runs(leaf)),
        "the leaf ended"
    );
    assert!(crate::isolation::poll::wait(
        Duration::from_secs(30),
        || { presence(leader, start, Some(&ledger)) == Presence::Absent }
    ));
}

/// A process that left the group and whose parent died is no longer the group's or any member's
/// descendant: only the ledger names it. With the ledger its unit stays present until the sweep
/// ends it; without one the empty group is all that can be told.
#[test]
fn a_member_whose_parents_died_is_found_only_through_the_ledger() {
    let dir = tempfile::tempdir().expect("scratch");
    let (leader, start, leaf) = dead_leader(dir.path(), NEW_SESSION);
    assert!(runs(leaf));
    let ledger = dir.path().join("members.json");
    assert_eq!(presence(leader, start, Some(&ledger)), Presence::Absent);
    let born = task_of(leaf).expect("read").expect("it runs").started;
    let boot = fastgate_base::process::linux::boot_id().expect("boot ID");
    let written = serde_json::json!({
        "boot_id": boot,
        "launcher": {"pid": leader, "ticks": start},
        "members": [{"pid": leaf, "ticks": born}],
    });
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
        crate::isolation::poll::wait(Duration::from_secs(30), || !runs(leaf)),
        "the leaf ended"
    );
    assert!(crate::isolation::poll::wait(
        Duration::from_secs(30),
        || { presence(leader, start, Some(&ledger)) == Presence::Absent }
    ));
    assert!(crate::isolation::poll::wait(
        Duration::from_secs(30),
        || { matches!(sweep(leader, start, Some(&ledger)), Ok(Swept::Gone(_))) }
    ));
}

/// The second of two sweepers can look when the first one ended all and nobody collected the exits.
#[test]
fn a_group_that_holds_only_exits_needs_no_stop() {
    let dir = tempfile::tempdir().expect("scratch");
    let sleep = |group: u32| {
        let mut sleep = Command::new("sleep");
        fastgate_base::reaper::spawn(sleep.arg("60").process_group(group as i32)).expect("sleep")
    };
    let mut leader = sleep(0);
    let group = leader.id();
    let start = task_of(group).expect("read").expect("it runs").started;
    let mut member = sleep(group);
    let ledger = dir.path().join("members.json");
    write_ledger(&ledger, (group, start), &[member.id()]);
    let _ = leader.kill();
    let _ = leader.wait();
    // Its parent is this process, which collects it only below.
    let _ = member.kill();
    assert!(crate::isolation::poll::wait(
        Duration::from_secs(30),
        || !runs(member.id())
    ));
    // Its room stays charged until somebody collects the exit.
    assert_eq!(presence(group, start, Some(&ledger)), Presence::Present);
    assert_eq!(sweep(group, start, Some(&ledger)), Ok(Swept::Sent));
    let _ = member.wait();
    assert!(matches!(
        sweep(group, start, Some(&ledger)),
        Ok(Swept::Gone(_))
    ));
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

/// A sweep ends a group only through a ledger its own launcher wrote in this boot, and only while
/// that ledger names one of the group's processes. Once a group's leader is gone, a group under
/// its ID may be one an unrelated process made after the ID was reused. So every other ledger is
/// refused, not one process is ended, and the group's room stays held until its tree ends.
#[test]
fn a_group_no_ledger_ties_to_its_run_is_never_swept() {
    let dir = tempfile::tempdir().expect("scratch");
    // Born before the group, in no relation to it.
    let mut before = fastgate_base::reaper::spawn(Command::new("sleep").arg("30").process_group(0))
        .expect("an older process");
    let script = "sleep 30 & echo $! > \"$1.tmp\"; mv \"$1.tmp\" \"$1\"";
    let (leader, start, member) = dead_leader(dir.path(), script);
    let born = |pid| task_of(pid).expect("read").expect("it runs").started;
    let older = serde_json::json!([{"pid": before.id(), "ticks": born(before.id())}]);
    let own = serde_json::json!([{"pid": member, "ticks": born(member)}]);
    // The ledger names a process that has ended since, as a launcher's last write can.
    let _ = before.kill();
    let _ = before.wait();
    let boot = fastgate_base::process::linux::boot_id().expect("boot ID");
    let ledger = |name: &str, members: &serde_json::Value, launcher: Option<u64>| {
        let mut written = serde_json::json!({"boot_id": boot, "members": members});
        if let Some(started) = launcher {
            written["launcher"] = serde_json::json!({"pid": leader, "ticks": started});
        }
        let path = dir.path().join(format!("{name}.json"));
        std::fs::write(&path, written.to_string()).expect("the ledger");
        Some(path)
    };
    // A launcher that had the same ID and an earlier start, long before this group.
    let old = start.saturating_sub(1000).max(1);
    let gone = serde_json::json!([{"pid": 4_194_303_u32, "ticks": old}]);
    let none = serde_json::json!([]);
    let (unwritten, untied, unreadable) = (
        "no ledger its launcher wrote",
        "nothing shows",
        "cannot be read",
    );
    for (name, start, ledger, refusal) in [
        ("no-ledger", start, None, unwritten),
        (
            "never-written",
            start,
            Some(dir.path().join("never-written.json")),
            unwritten,
        ),
        (
            "no-launcher",
            start,
            ledger("no-launcher", &own, None),
            unreadable,
        ),
        (
            "another-launcher",
            start,
            ledger("another-launcher", &own, Some(start + 1)),
            unwritten,
        ),
        (
            "older-process",
            start,
            ledger("older-process", &older, Some(start)),
            untied,
        ),
        (
            "recycled-empty",
            old,
            ledger("recycled-empty", &none, Some(old)),
            untied,
        ),
        (
            "recycled-ended",
            old,
            ledger("recycled-ended", &gone, Some(old)),
            untied,
        ),
    ] {
        let refused = sweep(leader, start, ledger.as_deref());
        assert!(
            refused.as_ref().is_err_and(|why| why.contains(refusal)),
            "{name}: {refused:?}"
        );
        if let Some(path) = ledger.filter(|_| refusal == untied) {
            let known = ledger::read(&path).expect("the ledger");
            let found = tree(leader, start, &known).expect("the tree");
            assert!(!found.contains_key(&member), "{name}: {found:?}");
            assert_eq!(
                presence(leader, start, Some(&path)),
                Presence::Present,
                "{name}: its room stays charged"
            );
        }
        std::thread::sleep(Duration::from_millis(100));
        assert!(runs(member), "{name}: the sweep ended a process it refused");
    }
    // Once its own launcher's ledger names the member, the group is the run's.
    let named = ledger("own", &own, Some(start));
    assert_eq!(sweep(leader, start, named.as_deref()), Ok(Swept::Sent));
    assert!(
        crate::isolation::poll::wait(Duration::from_secs(30), || !runs(member)),
        "its own launcher's ledger lets the sweep end it"
    );
}
