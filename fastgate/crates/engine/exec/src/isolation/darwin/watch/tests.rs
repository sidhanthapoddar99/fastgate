use super::*;
use crate::isolation::darwin::source::table::{Shared, live};
use crate::isolation::darwin::stop::Sig;
use std::time::Duration;

const SESSION: u32 = 50;
const WATCHER: u32 = 50;

/// A session the watcher leads, with two target groups, 100 and 200, and a coordinator outside
/// both.
fn session(table: &Shared) -> Watch {
    let tracker = Tracker::new(SESSION, true, WATCHER);
    let mut watch = Watch::new(
        Box::new(table.clone()),
        Box::new(table.clone()),
        None,
        tracker,
    );
    table.0.put(live(60, 6, WATCHER, 60, SESSION), 10);
    for (leader, footprint) in [(100, 300), (200, 500)] {
        let head = live(leader, 10, 60, leader, SESSION);
        table.0.put(head.clone(), footprint);
        watch.add_group(&head).expect("recorded");
    }
    watch
}

/// A member found by a scan is in the ledger before the sample that follows it.
#[test]
fn a_new_member_is_in_the_ledger_before_the_next_sample() {
    let root = tempfile::tempdir().expect("fixture");
    let file = root.path().join("r+n.members");
    let table = Shared::default();
    let mut watch = session(&table);
    let me = fastgate_base::process::Identity::this().expect("this process");
    watch
        .keep_ledger(Ledger::new(&file, me))
        .expect("written at once");
    let named = |file| crate::isolation::darwin::ledger::read(file).expect("read");
    assert_eq!(named(&file).map(|m| m.len()), Some(2));
    table.0.put(live(101, 11, 100, 100, SESSION), 1);
    let now = Instant::now() + SCAN_EVERY;
    watch.tick(now);
    let written = named(&file).expect("this boot's ledger");
    let pids: Vec<u32> = written.iter().map(|member| member.pid).collect();
    assert!(pids.contains(&101) && pids.contains(&60), "{pids:?}");
}

/// Over the budget, the target group with the largest footprint is frozen and killed, and the
/// kill is kept for the report; the other target goes on.
#[test]
fn over_its_budget_the_largest_target_is_killed_and_the_kill_kept() {
    let table = Shared::default();
    let mut watch = session(&table);
    watch.police(Some(700));
    watch.tick(Instant::now());
    let kill = watch.policed().expect("policed");
    assert_eq!((kill.sampled, kill.budget), (810, 700));
    assert_eq!(
        table.0.signals(),
        [
            ("g200".to_owned(), Sig::Stop),
            ("g200".to_owned(), Sig::Kill)
        ]
    );
    assert_eq!(watch.peak(), Some(810));
    let later = Instant::now() + Duration::from_millis(250);
    watch.tick(later);
    assert_eq!(table.0.signals().len(), 2, "the other target goes on");
}

#[test]
fn under_its_budget_nothing_is_killed_and_the_peak_is_kept() {
    let table = Shared::default();
    let mut watch = session(&table);
    watch.police(Some(10_000));
    watch.tick(Instant::now());
    assert!(watch.policed().is_none());
    assert!(table.0.signals().is_empty());
    assert_eq!(watch.peak(), Some(810));
}

/// A tree whose memory no target group holds is killed whole.
#[test]
fn over_its_budget_with_no_target_holding_memory_the_whole_tree_is_killed() {
    let table = Shared::default();
    let tracker = Tracker::new(SESSION, true, WATCHER);
    let mut watch = Watch::new(
        Box::new(table.clone()),
        Box::new(table.clone()),
        None,
        tracker,
    );
    table.0.put(live(60, 6, WATCHER, 60, SESSION), 900);
    let first = Instant::now();
    watch.tick(first);
    watch.police(Some(100));
    watch.tick(first + SAMPLE_EVERY * 2);
    assert!(watch.policed().is_some());
    assert!(table.0.signals().contains(&("p60".to_owned(), Sig::Kill)));
}

#[test]
fn a_stop_after_the_lease_ends_still_reaches_every_member() {
    let table = Shared::default();
    let mut watch = session(&table);
    watch.end();
    watch.stop(StopStep::Polite).expect("sent");
    let sent = table.0.signals();
    for to in ["g100", "g200", "p60"] {
        assert!(sent.contains(&(to.to_owned(), Sig::Term)), "{to}: {sent:?}");
    }
}

/// A parent exits after being watched and leaves a newly forked child that only the census full
/// scan discovers: `census` and `sync_watches` must register that child before `wait_event` blocks.
#[test]
fn census_registers_a_child_left_by_an_exiting_parent_and_drops_broken_events() {
    use std::sync::{Arc, Mutex};

    #[derive(Clone, Default)]
    struct SpyEvents {
        watched: Arc<Mutex<Vec<u32>>>,
        fail_wait: bool,
    }
    impl ForkEvents for SpyEvents {
        fn watch(&mut self, pid: u32) -> Result<(), String> {
            self.watched.lock().unwrap().push(pid);
            Ok(())
        }
        fn drain(&mut self) -> Result<Vec<Event>, String> {
            Ok(Vec::new())
        }
        fn wait(&mut self, _wait: Duration) -> Result<Vec<Event>, String> {
            if self.fail_wait {
                Err("kqueue closed".into())
            } else {
                Ok(Vec::new())
            }
        }
    }

    let table = Shared::default();
    let spy = SpyEvents {
        watched: Arc::default(),
        fail_wait: true,
    };
    let tracker = Tracker::new(SESSION, false, WATCHER);
    let mut watch = Watch::new(
        Box::new(table.clone()),
        Box::new(table.clone()),
        Some(Box::new(spy.clone())),
        tracker,
    );
    let parent = live(100, 10, WATCHER, 100, SESSION);
    table.0.put(parent.clone(), 10);
    watch.add_group(&parent).expect("added");
    let mut synced = BTreeMap::new();
    assert!(watch.sync_watches(&mut synced));
    assert!(!watch.sync_watches(&mut synced));

    // Parent forks helper 101 and exits before the next enumeration.
    table.0.exit(100);
    table.0.put(live(101, 20, 100, 100, SESSION), 10);

    let census = watch.census(Leader {
        pid: 100,
        exited_unreaped: true,
    });
    assert!(matches!(census, Census::Populated { .. }), "{census:?}");
    assert!(
        spy.watched.lock().unwrap().contains(&101),
        "census must register newly discovered child 101"
    );
    assert!(
        watch.sync_watches(&mut synced),
        "sync_watches must report newly discovered child 101 so callers recount before blocking"
    );
    assert!(
        !watch.wait_event(Duration::from_millis(10)),
        "broken event source must return false and record trouble"
    );
    assert!(
        watch
            .trouble()
            .is_some_and(|why| why.contains("kqueue closed")),
        "{:?}",
        watch.trouble()
    );
}
