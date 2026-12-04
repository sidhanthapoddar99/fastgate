//! The order waiting runs go in: projects take turns by when each last got a grant, as the queue
//! records it on a real grant, and runs go in the order they registered. And a waiting run's
//! marks last while it waits, even while it is stopped.

use fastgate_diag::codes::queue as code;
use fastgate_queue::machine::Machine;
use fastgate_queue::model::Amount;
use fastgate_queue::{
    Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, RunId, Store, Wait,
};
use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

const GIB: u64 = 1 << 30;

fn queue(dir: &Path) -> Queue {
    let limits = Limits {
        reserve_cpu: Amount::Count(0),
        reserve_memory: Some(Amount::Count(0)),
        memory_floor: Amount::Count(GIB),
        disk_floor: Amount::Count(0),
        sweep_all_incremental: false,
        edit_lane: 25,
        starve_after: Duration::from_secs(600),
    };
    let mut q = Queue::new(Store::at(&dir.join("queue")).expect("store"), limits);
    q.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
    q
}

fn request(run: &str, project: &str) -> Request {
    Request {
        run: RunId::new(run).expect("id"),
        project: project.into(),
        worktree: "/w".into(),
        target: "t".into(),
        class: Class::Suite,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 6,
            threads_max: 6,
            memory: GIB,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        expected_ms: None,
        checkout_cap: Cap::default(),
    }
}

#[test]
fn after_a_real_grant_and_exit_the_other_project_goes_first() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let first = q
        .admit(request("a1", "a"), Wait::No, &mut |_| {})
        .expect("a's first run");
    first.release().expect("release the first lease");
    let blocker = q
        .admit(request("x", "x"), Wait::No, &mut |_| {})
        .expect("the blocker");
    let (tx, rx) = mpsc::channel();
    let mut waiters = Vec::new();
    // Project a's second run waits first, so its ticket is the older one.
    for (run, project) in [("a2", "a"), ("b1", "b")] {
        let (q, tx) = (q.clone(), tx.clone());
        waiters.push(std::thread::spawn(move || {
            let wait = Wait::Yes {
                poll: Duration::from_millis(20),
            };
            let lease = q
                .admit(request(run, project), wait, &mut |_| {})
                .expect("granted");
            tx.send(run).expect("sent");
            std::thread::sleep(Duration::from_millis(50));
            lease.release().expect("release the waiter lease");
        }));
        std::thread::sleep(Duration::from_millis(200));
    }
    blocker.release().expect("release the blocker");
    let order: Vec<&str> = (0..2)
        .map(|_| rx.recv_timeout(Duration::from_secs(10)).expect("a grant"))
        .collect();
    assert_eq!(order, ["b1", "a2"], "a was served last, so b goes first");
    for w in waiters {
        w.join().expect("a waiter");
    }
}

#[test]
fn turns_that_cannot_be_read_are_an_error_never_a_first_use() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    std::fs::write(q.store.root().join("turns.json"), "{not json").expect("write");
    let d = q
        .admit(request("r", "p"), Wait::No, &mut |_| {})
        .expect_err("the turns are not known");
    assert_eq!(d.code.id, code::UNREADABLE_ENTRY.id);
    assert!(d.cause.contains("turns.json"), "{}", d.cause);
}

#[test]
fn turns_from_an_old_writer_are_compacted_and_keep_the_newest_projects() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_millis() as u64;
    let served: std::collections::BTreeMap<_, _> = (0..4_000)
        .map(|i| (format!("{i:04}-{}", "p".repeat(260)), now - 4_000 + i))
        .collect();
    let newest = served.last_key_value().expect("newest").0.clone();
    let path = q.store.root().join("turns.json");
    let history = serde_json::json!({"format": 1, "served": served});
    let bytes = serde_json::to_vec(&history).expect("history");
    assert!(bytes.len() > 1 << 20);
    std::fs::write(&path, bytes).expect("legacy history");

    let lease = q
        .admit(request("r", "new"), Wait::No, &mut |_| {})
        .expect("legacy history does not block a grant");
    assert!(path.metadata().expect("metadata").len() <= 1 << 20);
    let a = q.store.admission().expect("lock");
    let served = q.store.served(&a).expect("bounded history");
    assert_eq!(served.get(&newest), Some(&(now - 1)));
    assert!(served.contains_key("new"));
    drop(a);
    drop(lease);
}

#[test]
fn an_extreme_legacy_turn_file_recovers_with_a_bounded_read() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let path = q.store.root().join("turns.json");
    let project = "p".repeat(3 << 20);
    let history = format!(r#"{{"format":1,"served":{{"{project}":0}}}}"#);
    std::fs::write(&path, history).expect("legacy history");
    let _lease = q
        .admit(request("next", "p"), Wait::No, &mut |_| {})
        .expect("admission recovers");
    assert!(path.metadata().expect("metadata").len() <= 1 << 20);
}

#[test]
fn a_writer_cannot_publish_a_lease_its_reader_would_refuse() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let mut oversized = request("big", "p");
    oversized.target = "t".repeat(1 << 20);
    let d = q
        .admit(oversized, Wait::No, &mut |_| {})
        .expect_err("record exceeds reader bound");
    assert!(d.cause.contains("1 MiB"));
    assert!(!q.store.lease_path(&RunId::new("big").expect("id")).exists());
    q.admit(request("next", "p"), Wait::No, &mut |_| {})
        .expect("the queue is usable");
}

/// A waiting run's ticket as another process wrote it, locked while the returned file lives.
fn ticket(q: &Queue, run: &str, at_ms: u64, seq: u64) -> std::fs::File {
    let doc = serde_json::json!({
        "format": 1, "run": run,
        "who": {"project": run, "worktree": "/w", "target": "t", "class": "suite",
                "priority": "normal", "pid": 1, "pid_start": 1},
        "ask": {"threads_min": 6, "threads_max": 6, "memory": GIB, "slots": {}, "locks": {}},
        "cap": {"threads": null, "memory": null}, "bounds": [], "asked_at_ms": at_ms, "seq": seq,
    });
    let path = q.store.root().join(format!("tickets/{run}.json"));
    std::fs::write(&path, serde_json::to_vec(&doc).expect("JSON")).expect("write");
    let file = std::fs::File::open(&path).expect("open");
    file.lock().expect("lock");
    file
}

#[test]
fn two_runs_that_asked_in_one_millisecond_go_in_the_order_they_registered() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let _blocker = q
        .admit(request("x", "x"), Wait::No, &mut |_| {})
        .expect("the blocker");
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("time")
        .as_millis() as u64;
    // `zz` registered first, `aa` after it, in the same millisecond.
    let _first = ticket(&q, "zz", at, 1);
    let _second = ticket(&q, "aa", at, 2);
    let snap = q.snapshot().expect("the queue");
    let place = |run: &str| {
        snap.waiting
            .iter()
            .find(|w| w.run.as_str() == run)
            .expect("waits")
            .place
    };
    assert_eq!((place("zz"), place("aa")), (1, 2), "{:?}", snap.waiting);
}

#[test]
fn a_stalled_waiters_cancel_outlasts_another_admission() {
    let dir = tempfile::tempdir().expect("temp");
    let q = queue(dir.path());
    let _blocker = q
        .admit(request("x", "x"), Wait::No, &mut |_| {})
        .expect("the blocker");
    let file = ticket(&q, "stopped", 1, 0);
    // Stopped: it has not checked for a minute.
    let then = std::time::SystemTime::now() - Duration::from_secs(60);
    std::fs::File::options()
        .write(true)
        .open(q.store.root().join("tickets/stopped.json"))
        .and_then(|f| f.set_modified(then))
        .expect("aged");
    q.cancel(&RunId::new("stopped").expect("id"))
        .expect("cancelled");
    let _ = q.admit(request("other", "o"), Wait::No, &mut |_| {});
    assert!(
        q.store.is_cancelled(&RunId::new("stopped").expect("id")),
        "the cancel waits for the run to check again"
    );
    drop(file);
}
