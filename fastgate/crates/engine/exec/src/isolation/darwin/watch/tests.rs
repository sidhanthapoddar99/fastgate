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

/// A single command's group ledger keeps its leader and new members before the next sample.
#[test]
fn a_new_member_is_in_the_ledger_before_the_next_sample() {
    let root = tempfile::tempdir().expect("fixture");
    let file = root.path().join("r+n.members");
    let table = Shared::default();
    let tracker = Tracker::new(SESSION, false, WATCHER);
    let mut watch = Watch::new(
        Box::new(table.clone()),
        Box::new(table.clone()),
        None,
        tracker,
    );
    let head = live(100, 10, WATCHER, 100, SESSION);
    table.0.put(head.clone(), 10);
    watch.add_group(&head).expect("recorded");
    let me = fastgate_base::process::Identity::this().expect("this process");
    watch
        .keep_ledger(Ledger::new(&file, me))
        .expect("written at once");
    let named = |file| crate::isolation::darwin::ledger::read(file).expect("read");
    assert_eq!(named(&file).map(|m| m.len()), Some(1));
    table.0.put(live(101, 11, 100, 100, SESSION), 1);
    let now = Instant::now() + SCAN_EVERY;
    watch.tick(now);
    let written = named(&file).expect("this boot's ledger");
    let pids: Vec<u32> = written.iter().map(|member| member.pid).collect();
    assert!(pids.contains(&100) && pids.contains(&101), "{pids:?}");
}

fn churn_in_session(table: &Shared, watch: &mut Watch, file: &std::path::Path) -> (usize, Instant) {
    use std::os::unix::fs::MetadataExt;
    let ino = || std::fs::metadata(file).expect("stat").ino();
    let mut writes = 1usize;
    let mut last_ino = ino();
    let mut now = Instant::now();
    for i in 0..1_000u32 {
        let pid = 1_000 + i;
        table.0.put(live(pid, u64::from(pid), 60, 100, SESSION), 1);
        if i % 10 == 0 {
            now += SAMPLE_EVERY;
            watch.tick(now);
            let next = ino();
            if next != last_ino {
                writes += 1;
                last_ino = next;
            }
        }
        table.0.exit(pid);
    }
    now += SCAN_EVERY;
    watch.tick(now);
    if ino() != last_ino {
        writes += 1;
    }
    (writes, now)
}

/// 1,000 short in-session processes trigger no extra session ledger writes; one setsid member is
/// written at once on the tick and leaves the file as soon as it ends.
#[test]
fn session_ledger_skips_in_session_churn_and_tracks_escaped_lifecycle() {
    let root = tempfile::tempdir().expect("fixture");
    let file = root.path().join("run+n.members");
    let table = Shared::default();
    let mut watch = session(&table);
    let me = fastgate_base::process::Identity::this().expect("this process");
    watch
        .keep_ledger(Ledger::new(&file, me))
        .expect("initial ledger");
    let read = || {
        crate::isolation::darwin::ledger::read(&file)
            .expect("read")
            .expect("written")
    };
    assert!(read().is_empty());
    let (writes, now) = churn_in_session(&table, &mut watch, &file);
    assert!(writes <= 2, "expected <= 2 writes, saw {writes}");
    assert!(read().is_empty());

    // A setsid escapee (session != SESSION) is written at once and leaves when it ends.
    table.0.put(live(9_001, 9_001, 60, 9_001, 9_001), 1);
    watch.tick(now + SCAN_EVERY);
    let pids: Vec<u32> = read().iter().map(|m| m.pid).collect();
    assert_eq!(pids, [9_001]);

    table.0.exit(9_001);
    watch.tick(now + SCAN_EVERY);
    assert!(read().is_empty(), "ended escapee must leave the ledger");
}

/// Exceeding the session ledger byte limit records a warning without making census fail, so a
/// green run stays green.
#[test]
fn session_ledger_surfaces_trouble_when_byte_limit_is_exceeded() {
    let root = tempfile::tempdir().expect("fixture");
    let file = root.path().join("cap+n.members");
    let table = Shared::default();
    let mut watch = session(&table);
    let me = fastgate_base::process::Identity::this().expect("this process");
    watch
        .keep_ledger(Ledger::new(&file, me).with_limit(200))
        .expect("empty ledger fits");
    for pid in 9_100..9_110u32 {
        table.0.put(live(pid, u64::from(pid), 60, pid, pid), 1);
    }
    watch.tick(Instant::now() + SCAN_EVERY);
    let why = watch.ledger_trouble().expect("ledger trouble recorded");
    assert!(why.contains("exceeds 1 MiB"), "{why}");
    assert!(
        matches!(watch.census(Leader::NONE), Census::Populated { .. }),
        "session census must not become unreadable on a ledger write error"
    );
}

/// A single command's group ledger keeps failing census and preserves unwritten members on error.
#[test]
fn group_ledger_keeps_unwritten_members_and_fails_census_on_write_error() {
    let root = tempfile::tempdir().expect("fixture");
    let file = root.path().join("grp+n.members");
    let table = Shared::default();
    let mut watch = Watch::new(
        Box::new(table.clone()),
        Box::new(table.clone()),
        None,
        Tracker::new(SESSION, false, WATCHER),
    );
    let head = live(100, 10, WATCHER, 100, SESSION);
    table.0.put(head.clone(), 10);
    watch.add_group(&head).expect("added");
    let me = fastgate_base::process::Identity::this().expect("this process");
    watch
        .keep_ledger(Ledger::new(&file, me).with_limit(240))
        .expect("leader fits");
    for pid in 101..115u32 {
        table.0.put(live(pid, u64::from(pid), 100, 100, SESSION), 1);
    }
    watch.tick(Instant::now() + SCAN_EVERY);
    assert!(
        watch.tracker().unwritten().is_some(),
        "failed group ledger write must not mark members written"
    );
    assert!(matches!(
        watch.census(Leader {
            pid: 100,
            exited_unreaped: false,
        }),
        Census::Unreadable(why) if why.contains("exceeds 1 MiB")
    ));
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
