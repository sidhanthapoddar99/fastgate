use super::*;
use crate::isolation::darwin::source::table::{Table, live};

const SESSION: u32 = 900;
const WATCHER: u32 = 50;
const GROUP: u32 = 100;

fn pids(tracker: &Tracker) -> Vec<u32> {
    tracker.members().iter().map(|member| member.pid).collect()
}

/// A tree a supervisor started in its own session: one group, led by 100.
fn group_tree(table: &Table) -> Tracker {
    let mut tracker = Tracker::new(SESSION, false, WATCHER);
    let head = live(GROUP, 10, WATCHER, GROUP, SESSION);
    table.put(head.clone(), 1);
    tracker.add_group(&head);
    tracker
}

#[test]
fn a_scan_takes_the_groups_members_and_their_descendants_by_parent() {
    let table = Table::default();
    let mut tracker = group_tree(&table);
    table.put(live(101, 11, GROUP, GROUP, SESSION), 1);
    table.put(live(102, 12, 101, 102, SESSION), 1);
    table.put(live(103, 13, 102, 103, SESSION), 1);
    let found = tracker.scan(&table).expect("scanned");
    assert_eq!(found.len(), 3);
    let mut seen = pids(&tracker);
    seen.sort_unstable();
    assert_eq!(seen, [100, 101, 102, 103]);
}

#[test]
fn a_process_neither_placed_nor_descended_is_no_member() {
    let table = Table::default();
    let mut tracker = group_tree(&table);
    table.put(live(200, 20, WATCHER, 200, SESSION), 1);
    table.put(live(201, 21, 200, 200, SESSION), 1);
    table.put(live(300, 30, 1, 300, 300), 1);
    tracker.scan(&table).expect("scanned");
    assert_eq!(pids(&tracker), [100]);
}

/// A member's ID that now names another process does not make that process's children members.
#[test]
fn the_children_of_a_reused_id_are_no_members() {
    let table = Table::default();
    let mut tracker = group_tree(&table);
    table.put(live(101, 11, GROUP, GROUP, SESSION), 1);
    tracker.scan(&table).expect("scanned");
    table.put(live(101, 99, 1, 101, 101), 1);
    table.put(live(104, 100, 101, 101, 101), 1);
    tracker.scan(&table).expect("scanned");
    let mut seen = pids(&tracker);
    seen.sort_unstable();
    assert_eq!(seen, [100, 101]);
}

/// The watcher may lead the session; it is never a member, so a stop never reaches it.
#[test]
fn the_watcher_is_never_a_member() {
    let table = Table::default();
    let mut tracker = Tracker::new(WATCHER, true, WATCHER);
    table.put(live(WATCHER, 1, 1, WATCHER, WATCHER), 1);
    table.put(live(101, 11, WATCHER, WATCHER, WATCHER), 1);
    tracker.scan(&table).expect("scanned");
    assert_eq!(pids(&tracker), [101]);
}

#[test]
fn a_session_the_tree_leads_makes_every_process_in_it_a_member() {
    let table = Table::default();
    let mut tracker = Tracker::new(WATCHER, true, WATCHER);
    table.put(live(101, 11, 1, 101, WATCHER), 1);
    table.put(live(102, 12, 1, 102, SESSION), 1);
    tracker.scan(&table).expect("scanned");
    assert_eq!(pids(&tracker), [101]);
    assert_eq!(tracker.escaped(), 0);
}

/// A member that starts a session of its own is still followed, and counted as escaped once.
#[test]
fn a_member_that_starts_its_own_session_is_kept_and_counted_as_escaped() {
    let table = Table::default();
    let mut tracker = group_tree(&table);
    table.put(live(101, 11, GROUP, GROUP, SESSION), 1);
    tracker.scan(&table).expect("scanned");
    assert_eq!(tracker.escaped(), 0);
    table.put(live(101, 11, GROUP, 101, 101), 1);
    tracker.scan(&table).expect("scanned");
    tracker.scan(&table).expect("scanned again");
    assert!(tracker.tracks(101));
    assert_eq!(tracker.escaped(), 1);
}

/// Outside a session of its own, a member that moves to another group has left the tree's
/// groups, which is an escape; inside a session the tree leads, it has not left the session.
#[test]
fn leaving_the_groups_is_an_escape_only_outside_a_session_the_tree_leads() {
    let table = Table::default();
    let mut tracker = group_tree(&table);
    table.put(live(101, 11, GROUP, 101, SESSION), 1);
    tracker.scan(&table).expect("scanned");
    assert_eq!(tracker.escaped(), 1);

    let table = Table::default();
    let mut tracker = Tracker::new(WATCHER, true, WATCHER);
    table.put(live(101, 11, WATCHER, 101, WATCHER), 1);
    tracker.scan(&table).expect("scanned");
    assert_eq!(tracker.escaped(), 0);
}

#[test]
fn a_fork_event_takes_the_children_of_a_member_only() {
    let table = Table::default();
    let mut tracker = group_tree(&table);
    table.put(live(101, 11, GROUP, 101, 101), 1);
    table.put(live(201, 21, 200, 200, SESSION), 1);
    let found = tracker.forked(&table, GROUP).expect("read");
    assert_eq!(found.len(), 1);
    assert!(tracker.tracks(101));
    assert_eq!(tracker.escaped(), 1, "it left the session at once");
    assert!(tracker.forked(&table, 200).expect("read").is_empty());
    assert!(!tracker.tracks(201));
}

#[test]
fn each_member_is_given_to_the_ledger_once() {
    let table = Table::default();
    let mut tracker = group_tree(&table);
    assert_eq!(tracker.unwritten().map(<[_]>::len), Some(1));
    assert_eq!(
        tracker.unwritten().map(<[_]>::len),
        Some(1),
        "an unconfirmed write stays pending"
    );
    tracker.mark_written();
    assert!(tracker.unwritten().is_none());
    table.put(live(101, 11, GROUP, GROUP, SESSION), 1);
    tracker.scan(&table).expect("scanned");
    assert_eq!(tracker.unwritten().map(<[_]>::len), Some(2));
    tracker.mark_written();
    assert!(tracker.unwritten().is_none());
}

#[test]
fn an_ended_member_is_still_named_but_no_longer_tracked() {
    let table = Table::default();
    let mut tracker = group_tree(&table);
    let head = tracker.members()[0].clone();
    tracker.ended(&head);
    assert!(!tracker.tracks(GROUP));
    assert!(tracker.unended().is_empty());
    assert_eq!(tracker.members(), [head]);
}

/// A member marked ended after a transient miss becomes tracked and live-escaped again if a later
/// scan reads the same identity alive.
#[test]
fn a_member_read_alive_again_clears_ended() {
    let table = Table::default();
    let mut tracker = Tracker::new(WATCHER, true, WATCHER);
    let escapee = live(201, 21, WATCHER, 201, 201);
    table.put(escapee.clone(), 1);
    tracker.take(&escapee);
    assert!(tracker.tracks(201));
    assert_eq!(
        tracker.live_escaped(),
        std::slice::from_ref(&escapee.identity)
    );

    tracker.ended(&escapee.identity);
    assert!(!tracker.tracks(201));
    assert!(tracker.live_escaped().is_empty());

    tracker.scan(&table).expect("scanned");
    assert!(tracker.tracks(201));
    assert_eq!(tracker.live_escaped(), [escapee.identity]);
}

/// A member that forks and exits before its fork is read leaves its child to launchd; the child
/// is still found in the tree's group.
#[test]
fn the_child_of_a_member_that_exited_before_its_fork_was_read_is_found_in_the_group() {
    let table = Table::default();
    let mut tracker = group_tree(&table);
    table.put(live(101, 11, GROUP, GROUP, SESSION), 1);
    tracker.scan(&table).expect("scanned");
    table.reap(101);
    table.put(live(102, 12, 1, GROUP, SESSION), 1);
    table.put(live(300, 30, 1, 300, SESSION), 1);
    let found = tracker.forked(&table, 101).expect("read");
    assert_eq!(found.len(), 1);
    assert!(tracker.tracks(102));
    assert!(!tracker.tracks(300));
}
