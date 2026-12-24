//! What a command inside a run sees while the run's limit goes up: a real slice, a real launcher and
//! a worker in it, with the record written step by step.

use super::GIB;
use crate::launch::tests::inherited_start::may_start;
use crate::launch::tests::startup_ack::{helper, wait_for};
use crate::launch::tests::{fixture_queue, fixture_request};
use crate::launch::{Ended, Launch};
use crate::store::LaunchRecord;
use crate::{Lease, Store};
use fastgate_base::test_wait::HUNG;
use fastgate_exec::capabilities::Limit;
use fastgate_schedule::{Wait, model};
use std::path::Path;

/// Set for the worker inside the run: the folder both sides use.
const WORKER: &str = "FG_TEST_GROWN_ROOT";

/// The kernel already allows what the run was only promised. A command inside it starts all the
/// same, and may use no more than what is confirmed: neither the memory nor the threads.
#[test]
fn a_nested_run_starts_while_the_limit_is_ahead_of_the_record() {
    if let Some(root) = std::env::var_os(WORKER) {
        return nested(Path::new(&root));
    }
    let case =
        "lease::growth::tests::nested::a_nested_run_starts_while_the_limit_is_ahead_of_the_record";
    let Some(root) = private_queue(case) else {
        return;
    };
    let (peer, mut lease) = granted(root.path());
    let worker = [
        std::env::current_exe().unwrap().into_os_string(),
        "--exact".into(),
        case.into(),
        "--nocapture".into(),
    ];
    let Launch::Started(started) = lease
        .launch(&worker, |cmd| {
            cmd.env(fastgate_base::env::PRIVATE_QUEUE_ENV, root.path())
                .env(WORKER, root.path());
        })
        .unwrap()
    else {
        panic!("unexpected cancellation")
    };
    wait_for(&root.path().join("runs"));
    let record = written(&lease, |record| {
        (record.expanded_threads, record.promised_memory) = (Some(2), Some(8 * GIB));
    });
    assert_eq!(
        record.raise(8 * GIB, &mut Default::default(), HUNG),
        Ok(true)
    );
    std::fs::write(root.path().join("promised"), "").unwrap();
    wait_for(&root.path().join("refused"));
    let record = written(&lease, |record| {
        (record.expanded_memory, record.promised_memory) = (Some(8 * GIB), None);
    });
    // The run borrowed 4 GiB and gave them back, so the limit is above what it is charged for.
    assert_eq!(
        record.raise(12 * GIB, &mut Default::default(), HUNG),
        Ok(true)
    );
    std::fs::write(root.path().join("confirmed"), "").unwrap();
    let finished = started.wait().unwrap();
    assert!(
        matches!(&finished.ended, Ended::Exited(status) if status.success()),
        "{finished:?}"
    );
    assert!(root.path().join("verified").exists());
    lease.release().unwrap();
    peer.release().unwrap();
}

/// A folder in RAM for a queue of this process alone, because builds go into RAM only beside a queue
/// there. Without one the test `case` runs again in a process that has it, and there is nothing left
/// to do here.
pub(super) fn private_queue(case: &str) -> Option<tempfile::TempDir> {
    let root = crate::machine::builds::fixture_tmpfs();
    if Store::uses_private_fixture() {
        return Some(root);
    }
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", case, "--nocapture"])
        .env(fastgate_base::env::PRIVATE_QUEUE_ENV, root.path())
        .status()
        .unwrap();
    assert!(status.success());
    None
}

/// A run on one of two threads, with 4 GiB that may grow to 16, and the peer that holds the other.
pub(super) fn granted(root: &Path) -> (Lease, Lease) {
    granted_on(root, 4 * GIB)
}

/// The same with `memory` for each thread of the run.
pub(super) fn granted_on(root: &Path, memory: u64) -> (Lease, Lease) {
    use std::os::unix::fs::DirBuilderExt;
    let private = root.join("fastgate");
    let mut folder = std::fs::DirBuilder::new();
    folder.mode(0o700).create(&private).unwrap();
    let mut queue = scoped(&Store::at(&private.join("queue")).unwrap());
    let ask = |run: &str, threads| {
        let run = fastgate_base::RunId::new(run).unwrap();
        fixture_request(root, run, threads)
    };
    queue.scopes = false;
    let peer = queue.admit(ask("peer", 1), Wait::No, &mut |_| {}).unwrap();
    queue.scopes = true;
    assert!(queue.enclosing_for_run(false).unwrap().is_none());
    let mut own = ask("grows", 2);
    own.ask.threads_min = 1;
    own.ask.memory = memory;
    own.ask.grow = Some(model::Growth {
        per_thread: memory,
        most: 16 * GIB,
        ..Default::default()
    });
    let mut lease = queue.admit(own, Wait::No, &mut |_| {}).unwrap();
    assert_eq!((lease.threads(), lease.memory()), (1, memory));
    lease.launcher = Some(helper());
    (peer, lease)
}

/// The launch record of `lease` as `change` leaves it.
pub(super) fn written(lease: &Lease, change: impl FnOnce(&mut LaunchRecord)) -> LaunchRecord {
    let admission = lease.store.admission().unwrap();
    let mut record = lease
        .store
        .registered_launch(&lease.registration())
        .unwrap();
    change(&mut record);
    lease
        .store
        .write_launch(&admission, lease.run(), &record)
        .unwrap();
    admission.release().unwrap();
    record
}

/// The worker's side: a command of the run, and a run it nests.
fn nested(root: &Path) {
    let store = Store::at(&root.join("fastgate/queue")).unwrap();
    let lease = scoped(&store).enclosing_for_run(true).unwrap().unwrap();
    let registration = lease.registration();
    let before = store.registered_launch(&registration).unwrap();
    std::fs::write(root.join("runs"), "").unwrap();
    wait_for(&root.join("promised"));
    // The record was read before the promise, and the limit is up since.
    let dir = before.slice_dir.clone().unwrap();
    crate::admit::child::verify_as(&store, &registration, &dir, before).unwrap();
    may_use(&store, 1, 4 * GIB);
    let refused = asks_six(&store, root).unwrap_err();
    assert!(
        refused.cause.contains("the enclosing grant holds 4.0 GiB"),
        "{refused:?}"
    );
    std::fs::write(root.join("refused"), "").unwrap();
    wait_for(&root.join("confirmed"));
    may_use(&store, 2, 8 * GIB);
    asks_six(&store, root).unwrap();
    let held = scoped(&store).enclosing_for_run(true).unwrap().unwrap();
    assert_eq!(held.slice_applied(&dir).memory, Limit::Kernel(12 * GIB));
    // Only a host with swap keeps the builds out of RAM.
    if let Err(why) = held.ram_builds(GIB, GIB) {
        assert!(why.starts_with("the host has swap"), "{why}");
    }
    // The run grows once more while a command inside it waits for the queue to start.
    let started = may_start(&lease, |held| {
        let mut record = store.registered_launch(&registration).unwrap();
        record.promised_memory = Some(12 * GIB);
        store.write_launch(held, lease.run(), &record).unwrap();
    });
    assert!(started.unwrap());
    std::fs::write(root.join("verified"), "").unwrap();
}

/// Everyone counts 8 GiB for the run, and a command of it starts and may use `threads` and `memory`.
fn may_use(store: &Store, threads: u32, memory: u64) {
    let lease = scoped(store).enclosing_for_run(true).unwrap().unwrap();
    let _admission = store.admission().unwrap();
    let scan = store.scan().unwrap();
    let own = scan.registered(&lease.registration()).unwrap();
    assert_eq!((own.charged_threads(), own.charged()), (2, 8 * GIB));
    store
        .verify_inherited(&scan, &lease.registration())
        .unwrap();
    lease.verify_capture_scope().unwrap();
    assert_eq!((lease.threads(), lease.runner_memory()), (threads, memory));
}

fn asks_six(store: &Store, root: &Path) -> fastgate_diag::Result<Lease> {
    let mut queue = scoped(store);
    assert!(queue.enclosing_for_run(false)?.is_none());
    let mut request = fixture_request(root, fastgate_base::RunId::generate(), 1);
    request.ask.memory = 6 * GIB;
    queue.admit(request, Wait::No, &mut |_| {})
}

/// A queue whose runs get slices. The limit this test itself runs under is not theirs.
pub(super) fn scoped(store: &Store) -> crate::Queue {
    let mut queue = fixture_queue(store);
    queue.scopes = true;
    queue.cgroups.clear();
    queue
}
