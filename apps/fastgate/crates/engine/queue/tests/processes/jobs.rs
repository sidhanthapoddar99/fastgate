//! A real queue launcher must reopen the same store and retire its own lease.

use super::{helper, serial};
use fastgate_queue::{Ended, Launch, RunState};
use fastgate_schedule::{Class, Wait};
use std::time::{Duration, Instant};

#[test]
fn the_queue_holds_the_real_lease_through_worker_retirement() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("private queue");
    std::fs::write(dir.path().join("meminfo"), "MemAvailable: 33554432 kB\n")
        .expect("fixed memory reading");
    let queue = helper::queue(dir.path());
    let request = helper::request("leaf", "p", Class::Suite, 1);
    let id = request.run.clone();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut lease = queue
        .admit(request, Wait::Until(deadline), &mut |_| {})
        .expect("job lease");

    assert_eq!(queue.store.state(&id).unwrap(), Some(RunState::Running));
    let Launch::Started(started) = lease
        .launch_with_memory_wait(
            &["touch".into(), "payload-ran".into()],
            fastgate_queue::launch::StartWait::Until(
                fastgate_base::deadline::MonotonicDeadline::from_instant(deadline).unwrap(),
            ),
            |proc| {
                proc.current_dir(dir.path());
            },
        )
        .expect("the real launcher reopened the store")
    else {
        panic!("unexpected cancellation");
    };
    let finished = started.wait().expect("the owned tree retired");
    assert!(matches!(finished.ended, Ended::Exited(status) if status.success()));
    assert_eq!(finished.left, 0);
    assert!(dir.path().join("payload-ran").is_file());
    lease.release().expect("release the verified retirement");
    assert!(queue.store.state(&id).unwrap().is_none());
}
