use super::*;
use crate::isolation::darwin::source::table::{Table, live, who};

const LEADER: u32 = 4100;
const MEMBER: u32 = 4101;
const SESSION: u32 = 900;
const WATCHER: u32 = 1;

fn leader(exited_unreaped: bool) -> Leader {
    Leader {
        pid: LEADER,
        exited_unreaped,
    }
}

#[test]
fn a_census_that_read_everything_has_no_gap() {
    assert!(!unread_leaves_gap(&[], leader(true)));
    assert!(!unread_leaves_gap(&[], leader(false)));
}

#[test]
fn the_held_exited_leader_counts_as_ended() {
    assert!(!unread_leaves_gap(&[LEADER], leader(true)));
}

#[test]
fn a_leader_not_known_to_have_exited_stays_a_gap() {
    assert!(unread_leaves_gap(&[LEADER], leader(false)));
}

#[test]
fn another_member_stays_a_gap_after_the_leader_exits() {
    assert!(unread_leaves_gap(&[MEMBER], leader(true)));
    assert!(unread_leaves_gap(&[LEADER, MEMBER], leader(true)));
    assert!(unread_leaves_gap(&[MEMBER, LEADER], leader(true)));
}

#[test]
fn a_process_that_no_signal_reaches_is_gone() {
    assert_eq!(unread_record(NullSignal::NoProcess, None), Unread::Gone);
    assert_eq!(unread_record(NullSignal::NoProcess, Some(9)), Unread::Gone);
}

#[test]
fn only_a_stamped_exit_proves_a_zombie() {
    assert_eq!(
        unread_record(NullSignal::Delivered, Some(9)),
        Unread::Exited
    );
    assert_eq!(
        unread_record(NullSignal::Delivered, Some(0)),
        Unread::Unknown
    );
    assert_eq!(unread_record(NullSignal::Delivered, None), Unread::Unknown);
}

#[test]
fn a_refused_signal_proves_nothing() {
    assert_eq!(unread_record(NullSignal::Refused, Some(9)), Unread::Unknown);
    assert_eq!(unread_record(NullSignal::Refused, None), Unread::Unknown);
}

/// A group of a leader and one child, as its supervisor started it.
fn started(table: &Table) -> Tracker {
    let mut tracker = Tracker::new(SESSION, false, WATCHER);
    let head = live(LEADER, 10, WATCHER, LEADER, SESSION);
    table.put(head.clone(), 1);
    table.put(live(MEMBER, 11, LEADER, LEADER, SESSION), 1);
    tracker.add_group(&head);
    tracker.scan(table).expect("scanned");
    assert_eq!(tracker.members().len(), 2);
    tracker
}

/// The leader its supervisor holds as a zombie cannot be read on Darwin. Once the supervisor's own
/// wait saw it exit, the group is empty when every other member ended.
#[test]
fn a_held_zombie_leader_that_cannot_be_read_lets_the_group_retire() {
    let table = Table::default();
    let mut tracker = started(&table);
    table.unread(LEADER);
    table.reap(MEMBER);
    assert_eq!(
        census(&mut tracker, &table, leader(true)),
        Census::Empty(Proof::Observed)
    );
}

#[test]
fn a_leader_that_cannot_be_read_and_was_not_seen_to_exit_proves_nothing() {
    let table = Table::default();
    let mut tracker = started(&table);
    table.unread(LEADER);
    table.reap(MEMBER);
    assert!(matches!(
        census(&mut tracker, &table, leader(false)),
        Census::Unreadable(_)
    ));
}

#[test]
fn a_member_that_cannot_be_read_keeps_the_census_unreadable() {
    let table = Table::default();
    let mut tracker = started(&table);
    table.exit(LEADER);
    table.unread(MEMBER);
    assert!(matches!(
        census(&mut tracker, &table, leader(true)),
        Census::Unreadable(_)
    ));
}

#[test]
fn a_running_member_keeps_the_tree_populated_after_its_leader_exits() {
    let table = Table::default();
    let mut tracker = started(&table);
    table.exit(LEADER);
    assert_eq!(
        census(&mut tracker, &table, leader(true)),
        Census::Populated { members: Some(1) }
    );
    table.exit(MEMBER);
    assert_eq!(
        census(&mut tracker, &table, leader(true)),
        Census::Empty(Proof::Observed)
    );
}

/// An ID that now names a process born at another time is a member that ended, not a member.
#[test]
fn a_reused_id_is_an_ended_member() {
    let table = Table::default();
    let mut tracker = started(&table);
    table.exit(LEADER);
    table.put(live(MEMBER, 99, 77, 77, 5), 1);
    assert_eq!(
        census(&mut tracker, &table, leader(true)),
        Census::Empty(Proof::Observed)
    );
}

/// A member forked after the tracker last looked is found by the scan the census makes once every
/// known member ended, so a tree is never shown empty past it.
#[test]
fn a_census_scans_after_the_last_member_ends_and_counts_a_late_child() {
    let table = Table::default();
    let mut tracker = started(&table);
    table.exit(LEADER);
    table.put(live(4102, 12, MEMBER, LEADER, SESSION), 1);
    table.exit(MEMBER);
    assert_eq!(
        census(&mut tracker, &table, leader(true)),
        Census::Populated { members: Some(1) }
    );
}

#[test]
fn a_scan_that_fails_proves_nothing() {
    let table = Table::default();
    let mut tracker = started(&table);
    table.exit(LEADER);
    table.exit(MEMBER);
    *table.scan_fails.lock().unwrap() = true;
    assert!(matches!(
        census(&mut tracker, &table, leader(true)),
        Census::Unreadable(_)
    ));
}

/// An escapee that started a session of its own is still a member, and the tree is not empty
/// while it runs.
#[test]
fn an_escapee_keeps_the_tree_populated_until_it_ends() {
    let table = Table::default();
    let mut tracker = started(&table);
    table.put(live(4103, 13, MEMBER, 4103, 4103), 1);
    tracker.scan(&table).expect("scanned");
    assert_eq!(tracker.escaped(), 1);
    table.exit(LEADER);
    table.exit(MEMBER);
    assert_eq!(
        census(&mut tracker, &table, leader(true)),
        Census::Populated { members: Some(1) }
    );
    table.reap(4103);
    assert_eq!(
        census(&mut tracker, &table, leader(true)),
        Census::Empty(Proof::Observed)
    );
}

const LAUNCHER: u32 = 700;

fn launcher() -> Identity {
    who(LAUNCHER, 5)
}

#[test]
fn a_session_is_present_while_its_launcher_runs() {
    let table = Table::default();
    table.put(live(LAUNCHER, 5, 1, LAUNCHER, LAUNCHER), 1);
    assert_eq!(
        presence(&table, &launcher(), LAUNCHER, Err("never read".into())),
        Presence::Present
    );
}

/// Once the launcher is dead, the ledger finds a member that left the session and lost its parent,
/// which no scan of the session can find.
#[test]
fn after_its_launcher_dies_a_session_is_present_while_a_ledger_member_runs() {
    let table = Table::default();
    let escapee = live(801, 8, 1, 801, 801);
    table.put(escapee.clone(), 1);
    let ledger = Ok(Some(vec![who(800, 7), escapee.identity.clone()]));
    assert_eq!(
        presence(&table, &launcher(), LAUNCHER, ledger),
        Presence::Present
    );
    table.reap(801);
    let ledger = Ok(Some(vec![who(800, 7), escapee.identity]));
    assert_eq!(
        presence(&table, &launcher(), LAUNCHER, ledger),
        Presence::Absent
    );
}

#[test]
fn after_its_launcher_dies_a_session_is_present_while_any_process_runs_in_it() {
    let table = Table::default();
    table.put(live(802, 9, 1, 802, LAUNCHER), 1);
    assert_eq!(
        presence(&table, &launcher(), LAUNCHER, Ok(None)),
        Presence::Present
    );
}

#[test]
fn a_session_whose_launcher_or_members_cannot_be_read_is_unknown() {
    let table = Table::default();
    table.unread(LAUNCHER);
    assert!(matches!(
        presence(&table, &launcher(), LAUNCHER, Ok(None)),
        Presence::Unknown(_)
    ));
    table.reap(LAUNCHER);
    assert!(matches!(
        presence(&table, &launcher(), LAUNCHER, Err("torn".into())),
        Presence::Unknown(_)
    ));
    table.unread(801);
    assert!(matches!(
        presence(&table, &launcher(), LAUNCHER, Ok(Some(vec![who(801, 8)]))),
        Presence::Unknown(_)
    ));
    table.reap(801);
    *table.scan_fails.lock().unwrap() = true;
    assert!(matches!(
        presence(&table, &launcher(), LAUNCHER, Ok(None)),
        Presence::Unknown(_)
    ));
}

/// A launcher whose ID now names another process, or a zombie, is dead.
#[test]
fn a_session_whose_launcher_ended_and_left_nothing_is_absent() {
    let table = Table::default();
    table.put(live(LAUNCHER, 6, 1, LAUNCHER, LAUNCHER + 1), 1);
    assert_eq!(
        presence(&table, &launcher(), LAUNCHER, Ok(None)),
        Presence::Absent
    );
    table.exit(LAUNCHER);
    assert_eq!(
        presence(&table, &launcher(), LAUNCHER, Ok(None)),
        Presence::Absent
    );
}

/// The kernel gives no ID out again while a session has it as its number. So when the launcher's ID
/// names another process, which leads a session of its own now, the launcher's session is gone.
#[test]
fn a_session_whose_number_was_given_out_again_is_absent_but_for_its_ledger() {
    let table = Table::default();
    table.put(live(LAUNCHER, 99, 1, LAUNCHER, LAUNCHER), 1);
    table.put(live(803, 100, LAUNCHER, 803, LAUNCHER), 1);
    assert_eq!(
        presence(&table, &launcher(), LAUNCHER, Ok(None)),
        Presence::Absent
    );
    let escapee = live(801, 8, 1, 801, 801);
    table.put(escapee.clone(), 1);
    let ledger = Ok(Some(vec![escapee.identity]));
    assert_eq!(
        presence(&table, &launcher(), LAUNCHER, ledger),
        Presence::Present
    );
}

#[test]
fn everything_that_holds_a_dead_launchers_session_is_named_even_beside_what_cannot_be_read() {
    let table = Table::default();
    let of = |ledger| occupants(&table, &launcher(), LAUNCHER, Ok(ledger));
    let escapee = live(801, 8, 1, 801, 801);
    table.put(escapee.clone(), 1);
    table.put(live(802, 9, 1, 802, LAUNCHER), 1);
    table.put(live(804, 9, 1, 804, 804), 1);
    table.unread(803);
    assert_eq!(of(Some(vec![escapee.identity])), Ok([801, 802].into()));
    table.exit(802);
    assert!(of(None).is_err());
    table.reap(803);
    assert_eq!(of(None), Ok(BTreeSet::new()));
}
