//! Tests of runs that build in one folder, which Cargo gives to one of them at a time.

use crate::{Lease, Probe, Queue, Store};
use fastgate_base::amount::Amount;
use fastgate_schedule::Limits;
use fastgate_schedule::model::{Builds, Machine};
use fastgate_schedule::request::{Request, Wait};
use fastgate_schedule::schedule::{Reason, Verdict};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const GIB: u64 = 1 << 30;

struct Folder {
    queue: Queue,
    dir: tempfile::TempDir,
}

impl Folder {
    fn new() -> Self {
        let dir = tempfile::tempdir().expect("temp");
        let limits = Limits {
            reserve_cpu: Amount::Count(0),
            ..Limits::fixture(1)
        };
        let store = Store::at(&dir.path().join("queue")).expect("store");
        let mut queue = Queue::new(store, limits);
        queue.probe = Probe::Fixed(Machine::fixed(8, 64 * GIB, 64 * GIB));
        queue.cgroups.clear();
        Self { queue, dir }
    }

    /// The file that says that the first build of `run` ended.
    fn ended(&self, run: &str) -> PathBuf {
        self.dir.path().join(run)
    }

    fn admit(
        &self,
        run: &str,
        wait: Wait,
        waits: &mut dyn FnMut(&Verdict),
    ) -> fastgate_diag::Result<Lease> {
        let mut request = Request::fixture(run, 2, GIB);
        request.builds = Some(Builds {
            folder: "/a/target".into(),
            ended: self.ended(run),
            patience_ms: 0,
        });
        self.queue.admit(request, wait, waits)
    }
}

fn until(time: Duration) -> Wait {
    Wait::Until(Instant::now() + time)
}

fn end(file: &Path) {
    std::fs::write(file, "").expect("the end of a build");
}

#[test]
fn a_run_holds_no_threads_until_the_build_in_its_folder_ended() {
    let folder = Folder::new();
    let first = folder.admit("first", Wait::No, &mut |_| {});
    let first = first.expect("the folder is free");
    let mut reasons = Vec::new();
    let second = folder.admit("second", until(Duration::from_secs(60)), &mut |verdict| {
        let Verdict::Waits { reason, .. } = verdict else {
            panic!("{verdict:?}")
        };
        reasons.push(reason.clone());
        let scan = folder.queue.store.scan().expect("scan");
        assert_eq!(scan.leases.len(), 1, "it holds nothing");
        end(&folder.ended("first"));
    });
    let second = second.expect("the first build ended");
    let run = first.run().clone();
    assert_eq!(reasons, [Reason::Builds { run }]);
    assert_eq!(second.threads(), 2, "both hold their threads now");
}

/// Cargo's own lock then puts them in order, as it does for every other program.
#[test]
fn no_run_is_refused_for_the_build_of_another_one() {
    let folder = Folder::new();
    let first = folder.admit("first", Wait::No, &mut |_| {});
    let first = first.expect("the folder is free");
    let now = folder.admit("now", Wait::No, &mut |_| {});
    now.expect("a run that cannot wait starts");
    let began = Instant::now();
    let late = folder.admit("late", until(Duration::from_secs(4)), &mut |_| {});
    late.expect("it starts when half its time is over");
    let waited = began.elapsed();
    assert!(waited >= Duration::from_millis(1_900), "{waited:?}");
    drop(first);
}
