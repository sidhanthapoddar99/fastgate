use super::*;
use crate::machine::Machine;
use crate::store::{Presence, liveness};
use crate::{Ask, Cap, Class, Limits, Priority, Probe, Queue, Request, Wait};

fn planned(root: &Path) -> (Store, Lease, Slice) {
    assert!(scope::available(), "the monitor proof needs a user manager");
    let store = Store::at(&root.join("queue")).expect("store");
    let limits = Limits::from_config(&Default::default()).expect("limits");
    let mut queue = Queue::new(store.clone(), limits);
    queue.scopes = false;
    queue.probe = Probe::Fixed(Machine::fixed(16, 128 << 30, 128 << 30));
    let run = RunId::new("pending-monitor").expect("id");
    let mut lease = queue
        .admit(
            Request {
                run: run.clone(),
                project: "fixture".into(),
                worktree: root.to_owned(),
                target: "fixture".into(),
                class: Class::Edit,
                priority: Priority::Normal,
                ask: Ask {
                    threads_min: 1,
                    threads_max: 1,
                    memory: 256 << 20,
                    slots: Default::default(),
                    locks: Default::default(),
                    alone: false,
                },
                cap: Cap::default(),
            },
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let slice = Slice::for_run(&run);
    lease.slice = Some(slice.clone());
    (store, lease, slice)
}

struct Monitor<'a> {
    slice: &'a Slice,
    owner: SliceOwnership,
}

impl<'a> Monitor<'a> {
    fn accepted(slice: &'a Slice, ack: &str, cap: u64, weight: u32) -> Self {
        let owner = slice
            .create(ack, cap, weight)
            .expect("systemd accepted the unit");
        let monitor = Self { slice, owner };
        let end = Instant::now() + Duration::from_secs(5);
        while slice.bind_ownership(&monitor.owner).is_err() {
            assert!(
                Instant::now() < end,
                "the accepted monitor did not activate"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        monitor
    }
}

impl Drop for Monitor<'_> {
    fn drop(&mut self) {
        self.slice.stop_owned(&self.owner, false);
    }
}

fn check_claim(store: &Store, id: &RunId, slice: &Slice, ack: &str) {
    let record = store.launch_record(id).expect("read").expect("record");
    assert_eq!(record.stage, Stage::Launching);
    assert_eq!(record.slice.as_deref(), Some(slice.name.as_str()));
    assert_eq!(record.slice_dir.as_ref(), Some(&slice.dir()));
    assert_eq!(record.ack.as_deref(), Some(ack));
    assert_eq!(record.slice_ownership, SliceOwnership::claim(ack));
}

fn reclaim(store: &Store, lease: Lease, slice: &Slice) -> PathBuf {
    let run = lease.run().clone();
    let path = store.lease_path(&run);
    lease.release().expect("retire starter");
    assert_ne!(liveness(&path), crate::store::Liveness::Alive);
    let lock = store.admission().expect("admission");
    let record = store.launch_record(&run).expect("read").expect("record");
    assert_eq!(record.presence(), Presence::Absent);
    let scan = store.scan().expect("scan");
    assert!(
        scan.dead.contains(&path),
        "the pending claim holds no grant"
    );
    store.reclaim(&lock, &scan.dead).expect("retire the lease");
    lock.release().expect("release admission");
    let pending = store.dir("cleanup").join(format!("{}.json", slice.name));
    assert!(pending.is_file(), "reclaim must keep the cleanup claim");
    pending
}

fn removed(store: &Store, slice: &Slice, pending: &Path) {
    let end = Instant::now() + Duration::from_secs(5);
    while pending.exists() {
        assert!(Instant::now() < end, "cleanup never settled {}", slice.name);
        store.cleanup();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!slice.dir().exists(), "the owned monitor was removed");
}

#[test]
fn a_lost_create_reply_leaves_a_recoverable_monitor_claim() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let id = lease.run().clone();
    let mut monitor = None;
    let result = lease.launch_with_creator(
        &["true".into()],
        StartWait::No,
        |_| panic!("the launcher must not spawn after a lost reply"),
        |planned, ack, cap, weight| {
            check_claim(&store, &id, planned, ack);
            monitor = Some(Monitor::accepted(&slice, ack, cap, weight));
            Err("the manager's reply was lost".into())
        },
    );
    let fault = result.expect_err("the unconfirmed create cannot start work");
    assert!(fault.cause.contains("reply was lost"));
    let pending = reclaim(&store, lease, &slice);
    removed(&store, &slice, &pending);
    drop(monitor);
}

#[test]
fn a_dead_starters_claim_waits_for_delayed_manager_creation() {
    let root = tempfile::tempdir().expect("private store");
    let (store, mut lease, slice) = planned(root.path());
    let id = lease.run().clone();
    let mut submitted = None;
    let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = lease.launch_with_creator(
            &["true".into()],
            StartWait::No,
            |_| panic!("the launcher must not be spawned"),
            |planned, ack, cap, weight| {
                check_claim(&store, &id, planned, ack);
                submitted = Some((ack.to_owned(), cap, weight));
                panic!("starter lost after sending before the reply");
            },
        );
    }));
    assert!(died.is_err());
    let (ack, cap, weight) = submitted.expect("a claim preceded submission");
    let pending = reclaim(&store, lease, &slice);
    store.cleanup();
    assert!(pending.is_file(), "a late create is still possible");
    let _monitor = Monitor::accepted(&slice, &ack, cap, weight);
    removed(&store, &slice, &pending);
}
