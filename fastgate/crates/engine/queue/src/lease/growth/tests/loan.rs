//! A live run borrows memory beside its own and gives it back, with a real slice.

use super::nested::{granted_on, private_queue, scoped, written};
use super::*;
use crate::history::MeasuredRun;
use crate::launch::{Launch, Started};
use crate::machine::{cgroup, procs};
use crate::store::LaunchRecord;
use fastgate_base::sync::lock;
use fastgate_base::test_wait::until;
use fastgate_schedule::model::Class;

type Lent = fastgate_diag::Result<()>;

/// A run that lives in a slice of its own.
struct Runs {
    root: tempfile::TempDir,
    lease: Lease,
    peer: Option<Lease>,
    started: Option<Box<Started>>,
    /// What its work was last told to use of a loan, in GiB.
    told: std::cell::Cell<u64>,
}

impl Runs {
    /// On 4 GiB, of which it uses nothing.
    fn new(root: tempfile::TempDir) -> Self {
        Self::on(root, 4 * GIB, "true")
    }

    /// On `memory`, with a command that holds what `holds` hands to its input.
    fn on(root: tempfile::TempDir, memory: u64, holds: &str) -> Self {
        let (peer, mut lease) = granted_on(root.path(), memory);
        let script = format!(
            "({holds}; touch runs; until [ -e done ]; do sleep 0.02; done) | tail -c {memory} >/dev/null"
        );
        let Launch::Started(started) = lease
            .launch(&["/bin/sh", "-c", &script].map(Into::into), |cmd| {
                cmd.current_dir(root.path())
                    .env(fastgate_base::env::PRIVATE_QUEUE_ENV, root.path());
            })
            .unwrap()
        else {
            panic!("unexpected cancellation")
        };
        // On a busy machine a run's slice can get very little CPU, and to fill memory takes some. So
        // the command has as long as it lives, and no fixed time.
        let launcher = procs::pin(started.pid()).unwrap();
        while !root.path().join("runs").is_file() {
            let ended = procs::exited_within(&launcher, Duration::from_millis(5)).unwrap();
            assert!(!ended, "the command ended before it held its memory");
        }
        Self {
            root,
            lease,
            peer: Some(peer),
            started: Some(started),
            told: Default::default(),
        }
    }

    fn events(&self) -> CapacityEvents {
        let mut events = self.lease.loans(&scoped(&self.lease.store).limits).unwrap();
        events.queue = scoped(&self.lease.store);
        events
    }

    /// As [`Self::events`], for the threads that the peer may give back.
    fn grows(&self) -> CapacityEvents {
        self.lease
            .subscribe(scoped(&self.lease.store), 2, || {})
            .unwrap()
    }

    /// The loan, in GiB, when the run wants `gib` and its work uses `uses` whatever it is told.
    fn lend(&self, events: &CapacityEvents, gib: u64, uses: u64) -> u64 {
        let settle = |bytes: u64| {
            self.told.set(bytes / GIB);
            Ok(uses * GIB)
        };
        let lent: Lent = events.lend(&self.lease, gib * GIB, &|| true, settle);
        lent.unwrap();
        self.lease.loan() / GIB
    }

    fn record(&self) -> LaunchRecord {
        let registration = self.lease.registration();
        self.lease.store.registered_launch(&registration).unwrap()
    }

    /// The limit goes up, for the run to have `gib` GiB of its own.
    fn raised(&self, events: &CapacityEvents, gib: u64) -> bool {
        let mut raises = lock(&self.lease.raises);
        raises.awaited = Some(gib * GIB);
        let promise = raises.promise(self.lease.runner_memory());
        let record = written(&self.lease, |record| record.promised_memory = promise);
        events.raised(&self.lease, &record, (1, 1), &mut raises)
    }

    /// What the kernel allows the run, what the queue charges it, and what a command inside it may
    /// count on, in GiB.
    fn stands(&self) -> (u64, u64, u64) {
        let record = self.record();
        let max = record.slice_dir.as_ref().unwrap().join("memory.max");
        let max: u64 = std::fs::read_to_string(max)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let scan = self.lease.store.scan().unwrap();
        assert!(scan.damaged.is_empty(), "{:?}", scan.damaged);
        let live = scan.registered(&self.lease.registration()).unwrap();
        let inside = record.runner_memory(self.lease.record()).unwrap();
        (max / GIB, live.charged() / GIB, inside / GIB)
    }

    fn end(mut self) {
        std::fs::write(self.root.path().join("done"), "").unwrap();
        self.started.take().unwrap().wait().unwrap();
        self.lease.release().unwrap();
        if let Some(peer) = self.peer {
            peer.release().unwrap();
        }
    }
}

#[test]
fn a_run_borrows_memory_and_gives_it_back() {
    let case = "lease::growth::tests::loan::a_run_borrows_memory_and_gives_it_back";
    let Some(root) = private_queue(case) else {
        return;
    };
    let mut run = Runs::new(root);
    let events = run.events();
    assert!(!events.changed());
    assert_eq!(run.lend(&events, 3, 0), 3);
    assert_eq!(
        run.told.get(),
        3,
        "the work hears of it once the limit is up"
    );
    assert_eq!(run.stands(), (7, 7, 4));
    assert_eq!(run.lease.runner_memory(), 4 * GIB);
    // More than the machine has leaves the loan as it is.
    assert_eq!(run.lend(&events, 1000, 3), 3);
    assert_eq!(run.stands(), (7, 7, 4));
    // What its work still uses is not taken away.
    assert_eq!(run.lend(&events, 0, 2), 2);
    assert_eq!((run.told.get(), run.stands()), (0, (7, 6, 4)));
    // The next run waits for no more than this one had of its own.
    std::fs::write(run.root.path().join("done"), "").unwrap();
    let mut finished = run.started.take().unwrap().wait().unwrap();
    finished.kernel_memory_peak = Some(6 * GIB);
    finished.measured = crate::history::Measured::at_kernel_peak(&finished);
    let sample = || MeasuredRun::judged(&finished, 0).unwrap();
    let history = |key| run.lease.store.workload_history("p", key, Class::Suite);
    for (key, sample, used) in [
        ("all", sample(), 6),
        ("own", sample().without_loan(&run.lease), 4),
    ] {
        history(key).unwrap().record_whole(sample, None).unwrap();
        let next = history(key).unwrap();
        assert_eq!(next.observed(), Some(used * GIB), "{key}");
        assert_eq!(next.needs(), Some(used * GIB / 4 * 5), "{key}");
    }
    run.lease.release().unwrap();
    run.peer.take().unwrap().release().unwrap();
}

/// The run gets more memory of its own, first what it borrowed already and then more than that.
#[test]
fn a_run_that_grows_owes_less() {
    let case = "lease::growth::tests::loan::a_run_that_grows_owes_less";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    let events = run.events();
    assert_eq!(run.lend(&events, 2, 2), 2);
    for (gib, stands) in [(5, (6, 6, 5)), (8, (8, 8, 8))] {
        assert!(run.raised(&events, gib));
        assert_eq!(run.stands(), stands, "{gib}");
    }
    assert_eq!(run.lend(&events, 1, 0), 1);
    assert_eq!(run.lend(&events, 0, 0), 0);
    assert_eq!(run.stands(), (9, 8, 8), "the kernel's limit stays");
    assert_eq!(run.record().promised_memory, None);
    run.end();
}

/// The limit went up for the run's own memory while it had a loan, and the queue could not be told.
/// The run gets what it was promised of its own at the next look, and the loan stays a loan.
#[test]
fn a_loan_never_becomes_the_runs_own() {
    let case = "lease::growth::tests::loan::a_loan_never_becomes_the_runs_own";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    let events = run.events();
    assert_eq!(run.lend(&events, 4, 4), 4);
    lock(&run.lease.raises).awaited = Some(6 * GIB);
    assert_eq!(run.stands(), (8, 8, 4));
    let grown = grow(&run.grows(), &run.lease, 1, 2);
    assert_eq!(grown, 1, "the peer has the other");
    assert_eq!(run.stands(), (8, 8, 6));
    assert_eq!(run.lend(&events, 0, 0), 0);
    assert_eq!(run.stands(), (8, 6, 6));
    run.end();
}

/// A run that waits for a higher limit of its own asks for that one when it borrows less, so the two
/// never take turns to give up each other's question.
#[test]
fn a_loan_asks_for_no_less_than_the_run_awaits() {
    let case = "lease::growth::tests::loan::a_loan_asks_for_no_less_than_the_run_awaits";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    let events = run.events();
    written(&run.lease, |record| record.promised_memory = Some(8 * GIB));
    lock(&run.lease.raises).awaited = Some(8 * GIB);
    assert_eq!(run.lend(&events, 2, 2), 2);
    assert_eq!(run.stands(), (8, 8, 4));
    run.end();
}

/// systemd cannot be asked for more memory of the run's own. That promise ends, and the run borrows
/// and gives back as before.
#[test]
fn a_limit_that_nobody_can_raise_holds_no_loan() {
    let case = "lease::growth::tests::loan::a_limit_that_nobody_can_raise_holds_no_loan";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    let events = run.events();
    assert_eq!(run.lend(&events, 2, 2), 2);
    let gone = LaunchRecord {
        slice_dir: Some("no.slice".into()),
        ..run.record()
    };
    let mut raises = lock(&run.lease.raises);
    raises.awaited = Some(8 * GIB);
    assert!(!events.raised(&run.lease, &gone, (1, 2), &mut raises));
    assert_eq!((raises.awaited, raises.loan), (None, 2 * GIB));
    drop(raises);
    assert_eq!(run.stands(), (6, 6, 4));
    for gib in [3, 0] {
        assert_eq!(run.lend(&events, gib, 0), gib);
        assert_eq!(run.stands(), (7, 4 + gib, 4));
    }
    run.end();
}

/// What the run says of its loan is what the queue charges it for, also when the queue goes out of
/// reach just then.
#[test]
fn a_loan_goes_back_only_once_the_queue_was_told() {
    let case = "lease::growth::tests::loan::a_loan_goes_back_only_once_the_queue_was_told";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    let events = run.events();
    assert_eq!(run.lend(&events, 3, 3), 3);
    let gate = run.lease.store.root().with_file_name("admit.lock");
    let away = run.lease.store.root().with_file_name("away.lock");
    let hide = || {
        std::fs::rename(&gate, &away).unwrap();
        std::fs::create_dir(&gate).unwrap();
    };
    let show = || {
        std::fs::remove_dir(&gate).unwrap();
        std::fs::rename(&away, &gate).unwrap();
    };
    // The queue goes away while the work hears that it gets less.
    let settle = |_| {
        hide();
        Ok(2 * GIB)
    };
    let lent: Lent = events.lend(&run.lease, 0, &|| true, settle);
    let charged = |gib: u64| Some((4 + gib) * GIB);
    assert_eq!((lent, run.lease.loan()), (Ok(()), 2 * GIB));
    assert_eq!(run.record().promised_memory, charged(2));
    assert_eq!(run.lend(&events, 0, 0), 2, "nobody could be told");
    assert_eq!(run.record().promised_memory, charged(2));
    show();
    assert_eq!(run.lend(&events, 0, 0), 0);
    assert_eq!(run.stands(), (7, 4, 4));
    run.end();
}

/// A run whose own work fills nearly all of its own memory gives back all it borrowed.
#[test]
fn a_run_that_uses_nearly_all_of_its_own_gives_all_of_a_loan_back() {
    let case = "lease::growth::tests::loan::a_run_that_uses_nearly_all_of_its_own_gives_all_of_a_loan_back";
    let Some(root) = private_queue(case) else {
        return;
    };
    const OWN: u64 = 256 << 20;
    let run = Runs::on(root, OWN, "head -c 243000000 /dev/zero");
    let slice = run.record().slice_dir.unwrap();
    until("the run to use nearly all", || {
        cgroup::taken(&slice).unwrap() > OWN / 10 * 9
    });
    let events = run.events();
    assert_eq!(run.lend(&events, 2, 2), 2);
    assert_eq!(run.lend(&events, 0, 0), 0);
    assert_eq!(run.record().promised_memory, None);
    run.end();
}

/// The free memory of the machine leaves out what a run holds, so the queue knows how much that is:
/// next to nothing for a run that waits, and its programs' memory for one that works.
#[test]
fn the_queue_knows_what_a_run_holds_while_it_reads_the_machine() {
    let case =
        "lease::growth::tests::loan::the_queue_knows_what_a_run_holds_while_it_reads_the_machine";
    let Some(root) = private_queue(case) else {
        return;
    };
    const OWN: u64 = 256 << 20;
    let run = Runs::on(root, OWN, "head -c 243000000 /dev/zero");
    let slice = run.record().slice_dir.unwrap();
    until("the run to use nearly all", || {
        cgroup::taken(&slice).unwrap() > OWN / 10 * 9
    });
    let queue = scoped(&run.lease.store);
    let own = run.lease.registration();
    let admission = run.lease.store.admission().unwrap();
    let mut scan = run.lease.store.scan().unwrap();
    queue.measured(&admission, &mut scan).unwrap();
    admission.release().unwrap();
    let held = |live: &fastgate_schedule::schedule::Live| live.held;
    assert!(held(scan.registered(&own).unwrap()) > OWN / 10 * 9);
    let peer = run.peer.as_ref().unwrap().registration();
    assert_eq!(held(scan.registered(&peer).unwrap()), 0, "it has no slice");
    // The slice stands for a container around it.
    let mut inside = run.lease.record().ticket.clone();
    inside.bounds = vec![slice];
    let limits = crate::admit::bounds_above(&inside, &mut scan.leases);
    assert_eq!(limits[0].read.as_ref().unwrap().max, OWN);
    let below = |run| scan.registered(run).unwrap().in_limits;
    assert!(below(&own) > OWN / 10 * 9);
    assert_eq!(below(&peer), 0);
    run.end();
}

/// Another run waits for memory. What the work of this one does not use is there for it at once, and
/// the rest as soon as it ends.
#[test]
fn a_loan_goes_back_for_a_run_that_waits() {
    let case = "lease::growth::tests::loan::a_loan_goes_back_for_a_run_that_waits";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    let mut events = run.events();
    assert_eq!(run.lend(&events, 4, 4), 4);
    assert!(!events.changed(), "nobody came");
    let ticket = Ticket::fixture("waits", 1, 1000 * GIB);
    let admission = run.lease.store.admission().unwrap();
    let waits = run.lease.store.write_ticket(&admission, &ticket).unwrap();
    admission.release().unwrap();
    until("it hears of the run", || events.changed());
    for (uses, left) in [(3, 3), (1, 1), (0, 0)] {
        assert_eq!(run.lend(&events, 4, uses), left);
        assert_eq!(run.stands(), (8, 4 + left, 4));
    }
    drop(waits);
    assert_eq!(run.lend(&events, 2, 0), 2);
    assert_eq!(run.stands(), (8, 6, 4));
    // Without a queue that can be read the run gets nothing.
    events.queue.probe = Probe::Fixed(Machine::fixed(2, GIB, GIB));
    assert_eq!(run.lend(&events, 2, 0), 0);
    run.end();
}

/// The queue lends what a run leaves idle once the run had its width for a while. A loan of memory
/// is written several times a second, and gives the run no new width.
#[test]
fn a_loan_of_memory_does_not_make_the_width_new() {
    let case = "lease::growth::tests::loan::a_loan_of_memory_does_not_make_the_width_new";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    let since = crate::clock::boot_ms().saturating_sub(60_000);
    // It gave threads to another run and has them again.
    written(&run.lease, |record| {
        (record.gave_way, record.width_since_ms) = (true, Some(since));
    });
    let events = run.events();
    for gib in [3, 1, 0] {
        assert_eq!(run.lend(&events, gib, gib), gib);
        let scan = run.lease.store.scan().unwrap();
        let live = scan.registered(&run.lease.registration()).unwrap();
        assert!(live.grown_ms >= Some(60_000), "{gib} GiB: {live:?}");
    }
    run.end();
}

/// A worker of the run borrowed memory and a thread, and was killed. The run goes on without them.
#[test]
fn a_run_takes_back_what_its_worker_borrowed() {
    let case = "lease::growth::tests::loan::a_run_takes_back_what_its_worker_borrowed";
    let Some(root) = private_queue(case) else {
        return;
    };
    let run = Runs::new(root);
    let before = run.record();
    written(&run.lease, |record| {
        (record.expanded_threads, record.promised_memory) = (Some(2), Some(8 * GIB));
    });
    assert_eq!(run.stands(), (4, 8, 4));
    run.lease.end_loans(&scoped(&run.lease.store)).unwrap();
    assert_eq!(run.stands(), (4, 4, 4));
    let after = run.record();
    assert!(after.width_since_ms.is_some(), "it has its own width again");
    let (width_since_ms, widths) = (None, before.widths.clone());
    assert_eq!(
        LaunchRecord {
            width_since_ms,
            widths,
            ..after
        },
        before
    );
    run.end();
}

/// The whole tree of a run dies while it has a loan. Nothing of it is charged any more.
#[test]
fn a_run_that_dies_leaves_no_loan() {
    let case = "lease::growth::tests::loan::a_run_that_dies_leaves_no_loan";
    let Some(root) = private_queue(case) else {
        return;
    };
    let mut run = Runs::new(root);
    let events = run.events();
    assert_eq!(run.lend(&events, 3, 3), 3);
    let store = run.lease.store.clone();
    let slice = run.record().slice_dir.unwrap();
    std::fs::write(slice.join("cgroup.kill"), "1").unwrap();
    assert!(run.started.take().unwrap().wait().is_err(), "it was killed");
    let registration = run.lease.registration();
    run.lease.release().unwrap();
    let admission = store.admission().unwrap();
    let scan = store.scan().unwrap();
    store.reclaim(&admission, &scan.dead).unwrap();
    let scan = store.scan().unwrap();
    assert!(scan.registered(&registration).is_none());
    assert_eq!(scan.leases.len(), 1, "the peer alone");
    assert!(!slice.exists());
    run.peer.take().unwrap().release().unwrap();
}

/// The peer releases the last thread as the limit goes up. The first table write
/// fails. Nothing else is granted, so the next look has to repeat the full grant.
#[test]
fn a_late_increase_reaches_the_cases_after_the_table_recovers() {
    use crate::run_table::tests::{denied::without_writes, turns};
    use fastgate_schedule::run_table::{Allowance, Next, Takes};

    let name = "a_late_increase_reaches_the_cases_after_the_table_recovers";
    let Some(root) = private_queue(&format!("lease::growth::tests::loan::{name}")) else {
        return;
    };
    let mut run = Runs::new(root);
    let events = run.grows();
    assert_eq!(run.lend(&run.events(), 4, 4), 4);
    lock(&run.lease.raises).awaited = Some(8 * GIB);
    run.peer.take().unwrap().release().unwrap();

    let mut width = 1;
    let mut allowance = Allowance {
        memory: 4 * GIB,
        most: None,
    };
    let (dir, _folder, table) = turns(allowance.memory);
    table.width(Some(width)).unwrap();
    let look = |width: &mut u32, allowance: &mut Allowance| {
        events.adjust_table(&run.lease, 2, &|| true, &table, width, allowance)
    };
    let first = without_writes(&dir, &table, || look(&mut width, &mut allowance));
    let Some(first) = first else {
        run.end();
        return;
    };
    let confirmed = (width, run.lease.runner_memory());
    let next = Next::Case {
        failed: false,
        takes: Takes::Unknown,
    };
    let ask = || table.launch(("a", 0), next, (8 * GIB, None));
    let refused = ask().is_err();
    let second = look(&mut width, &mut allowance);
    let after = run.lease.runner_memory();
    run.end();

    assert!(first.is_err(), "the first write must fail");
    assert_eq!(confirmed, (events.ceiling(), 8 * GIB));
    assert!(refused, "the table still holds only 4 GiB");
    second.expect("the same confirmed grant is published again");
    assert_eq!((width, allowance.memory), (2, 8 * GIB));
    assert_eq!(after, confirmed.1, "no new memory on the second look");
    ask().unwrap().expect("the case fits now").end().unwrap();
}

mod builds;
