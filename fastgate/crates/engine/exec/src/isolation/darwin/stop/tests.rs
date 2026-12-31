use super::*;
use crate::isolation::darwin::source::table::{Table, live, who};

const SESSION: u32 = 900;
const WATCHER: u32 = 50;
const GROUP: u32 = 100;

/// A group of a leader and one child, and an escapee that left both group and session.
fn tree(table: &Table) -> Tracker {
    let mut tracker = Tracker::new(SESSION, false, WATCHER);
    let head = live(GROUP, 10, WATCHER, GROUP, SESSION);
    table.put(head.clone(), 1);
    table.put(live(101, 11, GROUP, GROUP, SESSION), 1);
    table.put(live(102, 12, 101, 102, 102), 1);
    tracker.add_group(&head);
    tracker.scan(table).expect("scanned");
    tracker
}

fn names(sent: &[(String, Sig)], sig: Sig) -> Vec<String> {
    sent.iter()
        .filter(|(_, s)| *s == sig)
        .map(|(to, _)| to.clone())
        .collect()
}

#[test]
fn a_polite_stop_asks_each_group_and_each_member_outside_them() {
    let table = Table::default();
    let tracker = tree(&table);
    polite(&tracker, &table, &table).expect("sent");
    assert_eq!(
        table.signals(),
        [
            ("g100".to_owned(), Sig::Term),
            ("p102".to_owned(), Sig::Term)
        ]
    );
}

/// An ID that now names another process is never signalled.
#[test]
fn a_reused_id_is_never_signalled() {
    let table = Table::default();
    let tracker = tree(&table);
    table.put(live(102, 99, 1, 102, 102), 1);
    polite(&tracker, &table, &table).expect("sent");
    assert_eq!(table.signals(), [("g100".to_owned(), Sig::Term)]);
}

/// Every member is frozen before any is killed, and a child forked before its parent froze is
/// found by the scan between the two and frozen and killed too.
#[test]
fn a_hard_stop_freezes_everything_then_kills_and_catches_a_late_child() {
    let table = Table::default();
    let mut tracker = tree(&table);
    table.put(live(103, 13, 102, 103, 102), 1);
    hard(&mut tracker, &table, &table).expect("sent");
    let sent = table.signals();
    let first_kill = sent
        .iter()
        .position(|(_, sig)| *sig == Sig::Kill)
        .expect("a kill");
    assert!(
        sent[..first_kill].iter().all(|(_, sig)| *sig == Sig::Stop),
        "{sent:?}"
    );
    assert!(sent[first_kill..].iter().all(|(_, sig)| *sig == Sig::Kill));
    let stopped = names(&sent, Sig::Stop);
    let killed = names(&sent, Sig::Kill);
    for to in ["g100", "p102", "p103"] {
        assert!(stopped.contains(&to.to_owned()), "{to} frozen: {sent:?}");
        assert!(killed.contains(&to.to_owned()), "{to} killed: {sent:?}");
    }
    assert!(!sent.iter().any(|(to, _)| to == &format!("p{WATCHER}")));
}

#[test]
fn a_member_that_cannot_be_read_is_reported_and_the_rest_are_still_killed() {
    let table = Table::default();
    let mut tracker = tree(&table);
    table.unread(102);
    assert!(hard(&mut tracker, &table, &table).is_err());
    assert!(names(&table.signals(), Sig::Kill).contains(&"g100".to_owned()));
}

#[test]
fn no_stop_reaches_the_kernels_first_process_or_none() {
    for id in [0, 1] {
        assert!(Kernel.group(id, Sig::Term).is_err());
        assert!(Kernel.process(id, Sig::Term).is_err());
    }
}

/// Darwin refuses a signal to a group whose only processes are zombies; that group is stopped.
#[test]
fn a_refused_signal_to_a_group_of_zombies_stops_nothing_and_is_no_error() {
    let table = Table::default();
    tree(&table);
    table.exit(GROUP);
    table.exit(101);
    assert_eq!(refused(GROUP, &table), Ok(()));
}

#[test]
fn a_refused_signal_to_a_group_with_a_running_member_is_an_error() {
    let table = Table::default();
    tree(&table);
    table.exit(GROUP);
    assert!(refused(GROUP, &table).is_err());
}

/// With nothing new to find, every member is still frozen before the first kill.
#[test]
fn a_hard_stop_freezes_before_it_kills_even_when_the_tree_holds_still() {
    let table = Table::default();
    let mut tracker = tree(&table);
    hard(&mut tracker, &table, &table).expect("sent");
    assert_eq!(
        table.signals(),
        [
            ("g100".to_owned(), Sig::Stop),
            ("p102".to_owned(), Sig::Stop),
            ("g100".to_owned(), Sig::Kill),
            ("p102".to_owned(), Sig::Kill),
        ]
    );
}

/// The launcher's ID was given out again, to the shell of a new terminal. Its session is that
/// shell's, so only what the dead launcher's ledger names is ended.
#[test]
fn a_session_whose_number_was_given_out_again_is_left_alone() {
    let table = Table::default();
    let dead = who(SESSION, 10);
    let shell = live(SESSION, 99, 1, SESSION, SESSION);
    table.put(shell, 1);
    table.put(live(901, 100, SESSION, 901, SESSION), 1);
    let swept = abandoned(&dead, SESSION, Vec::new(), &table, &table);
    assert_eq!(table.signals(), [], "{swept:?}");
    assert_eq!(swept, Ok(Swept::Gone(Proof::Observed)));

    table.put(live(800, 12, 1, 800, 800), 1);
    table.put(live(801, 13, 800, 800, 800), 1);
    let named = vec![who(800, 12), who(802, 14)];
    let swept = abandoned(&dead, SESSION, named, &table, &table);
    assert_eq!(names(&table.signals(), Sig::Kill), ["p800", "p801"]);
    assert_eq!(swept, Ok(Swept::Gone(Proof::Observed)));
}

#[test]
fn everything_in_a_dead_launchers_own_session_is_ended() {
    let table = Table::default();
    table.put(live(901, 11, 1, 901, SESSION), 1);
    let swept = abandoned(&who(SESSION, 10), SESSION, Vec::new(), &table, &table);
    assert_eq!(names(&table.signals(), Sig::Kill), ["p901"]);
    assert_eq!(swept, Ok(Swept::Gone(Proof::Observed)));
}
