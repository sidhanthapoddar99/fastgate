//! A launch inside a run goes by the run's own record, which the run may change meanwhile.

use crate::Lease;
use crate::launch::ack::{AckFile, StartNotes, reserve_ack};
use crate::launch::launcher::{Call, args};
use crate::launch::{StartTimers, StartWindow};
use crate::scope::SliceOwnership;
use crate::store::Admission;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

/// Whether a command inside the run of `lease` may start, when `change` writes the run's record
/// between the two times the launch reads it.
pub(crate) fn may_start(
    lease: &Lease,
    change: impl FnOnce(&Admission),
) -> fastgate_diag::Result<bool> {
    let (store, registration) = (&lease.store, lease.registration());
    let (seq, ack) = (registration.seq, reserve_ack(store, &registration)?);
    AckFile::authorize(&ack, seq, None).unwrap();
    let mut file = AckFile::claim(&ack, seq, None).unwrap();
    let cancel = store.cancel_path(lease.run());
    let timers = StartTimers::begin(StartWindow::No);
    let mut words = args(&ack, &cancel, None, None, false, registration, timers);
    words.extend(["1", "/bin/true", "--", "true"].map(Into::into));
    let call = Call::parse(&words).unwrap();
    let held = store.admission().unwrap();
    std::thread::scope(|scope| {
        let start = scope.spawn(|| {
            let mut notes = StartNotes::new(&mut file, &ack);
            let (asked, owner) = (AtomicBool::new(false), SliceOwnership::default());
            let start = call.check_start(store, &asked, None, &owner, &mut notes)?;
            Ok(start.is_some())
        });
        wait_for_a_second_look_at("admit.lock");
        change(&held);
        held.release().unwrap();
        start.join().unwrap()
    })
}

/// Returns once this process has the queue's lock file open twice: the launch opens it after its
/// first read of the record, and then waits for the lock.
fn wait_for_a_second_look_at(lock: &str) {
    let open = || {
        let files = std::fs::read_dir("/proc/self/fd").unwrap();
        let files = files.filter_map(|file| std::fs::read_link(file.ok()?.path()).ok());
        files.filter(|file| file.ends_with(lock)).count()
    };
    let end = Instant::now() + Duration::from_secs(8);
    while open() < 2 {
        assert!(Instant::now() < end, "the launch did not come to the lock");
        std::thread::sleep(Duration::from_millis(1));
    }
}
