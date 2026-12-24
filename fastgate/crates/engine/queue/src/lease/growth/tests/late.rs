//! systemd answers too late: the limit goes up after the run gave up on it.

use super::nested::{granted, private_queue, scoped, written};
use super::*;
use crate::launch::tests::startup_ack::wait_for;
use crate::launch::{Ended, Launch};
use fastgate_base::sync::lock;

/// Looks once, and then until `memory` is the run's own, for `seconds` at most. Each look asks systemd
/// again for a moment only, and a busy one can take longer.
fn look(events: &CapacityEvents, lease: &Lease, memory: u64, seconds: u64) {
    let until = Instant::now() + Duration::from_secs(seconds);
    loop {
        assert_eq!(events.grow(lease, 1, 2), 1, "the peer holds the other");
        if lease.runner_memory() == memory || Instant::now() >= until {
            return;
        }
    }
}

/// The run gave up on 8 GiB after its two seconds, and systemd raised the limit since then, or never
/// read the request. Either way the next look gives everyone the memory, and the run may ask for more
/// again.
#[test]
fn a_limit_that_goes_up_late_is_the_runs_at_its_next_look() {
    let case = "lease::growth::tests::late::a_limit_that_goes_up_late_is_the_runs_at_its_next_look";
    let Some(root) = private_queue(case) else {
        return;
    };
    let (peer, mut lease) = granted(root.path());
    let script = "touch runs; while [ ! -e done ]; do sleep 0.02; done";
    let Launch::Started(started) = lease
        .launch(&["/bin/sh", "-c", script].map(Into::into), |cmd| {
            cmd.current_dir(root.path())
                .env(fastgate_base::env::PRIVATE_QUEUE_ENV, root.path());
        })
        .unwrap()
    else {
        panic!("unexpected cancellation")
    };
    wait_for(&root.path().join("runs"));
    let events = lease.subscribe(scoped(&lease.store), 2, || {}).unwrap();
    for (gib, arrives, seconds) in [(8, true, 0), (12, false, 10)] {
        let promised = written(&lease, |record| record.promised_memory = Some(gib * GIB));
        lock(&lease.raises).awaited = Some(gib * GIB);
        if arrives {
            let raised =
                promised.raise(gib * GIB, &mut Default::default(), Duration::from_secs(10));
            assert_eq!(raised, Ok(true));
        }
        look(&events, &lease, gib * GIB, seconds);
        let record = lease
            .store
            .registered_launch(&lease.registration())
            .unwrap();
        assert_eq!(lease.runner_memory(), gib * GIB);
        assert_eq!(record.expanded_memory, Some(gib * GIB));
        assert_eq!(record.promised_memory, None);
        assert_eq!(*lock(&lease.raises), Raises::default());
    }
    // A run that borrowed looks for no usual part, and hears of such a limit all the same.
    let mut lending = scoped(&lease.store);
    lending.limits = lending.limits.lending(true);
    let events = lease.subscribe(lending, 2, || {}).unwrap();
    let promised = written(&lease, |record| record.promised_memory = Some(16 * GIB));
    assert_eq!(
        promised.raise(16 * GIB, &mut Default::default(), Duration::from_secs(10)),
        Ok(true)
    );
    lock(&lease.raises).awaited = Some(16 * GIB);
    events.borrowed.store(true, Ordering::Release);
    let now = Use {
        width: 1,
        wanted: 2,
    };
    let next = events.adjust(&lease, now, |_| Ok::<_, Box<fastgate_diag::Diagnostic>>(1));
    assert_eq!(next.unwrap(), 1, "the peer holds the other");
    assert_eq!(lease.runner_memory(), 16 * GIB);

    std::fs::write(root.path().join("done"), "").unwrap();
    let finished = started.wait().unwrap();
    assert!(
        matches!(&finished.ended, Ended::Exited(status) if status.success()),
        "{finished:?}"
    );
    lease.release().unwrap();
    peer.release().unwrap();
}
