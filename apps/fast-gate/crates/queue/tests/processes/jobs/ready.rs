use super::{helper, serial};
use fast_gate_queue::jobs::lifecycle::{AdmittedJob, Job, Verdict};
use fast_gate_queue::model::{LockMode, Registration};
use fast_gate_queue::schedule::Verdict as Schedule;
use fast_gate_queue::store::JobLedger;
use fast_gate_queue::{Class, JobAdmission, Queue, QueuedJob, Reached, Request, RunId, Wait};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

struct Fixture {
    queue: Queue,
    ledger: JobLedger,
    invocation: Registration,
    checkout: PathBuf,
}

impl Fixture {
    fn new(checkout: &Path) -> Self {
        let mut queue = helper::queue(checkout);
        queue.scopes = false;
        let ledger = queue.store.activate_jobs().expect("activate jobs");
        queue.store = ledger.store().expect("open jobs");
        let invocation = ledger
            .register_invocation(RunId::new("invocation").unwrap(), checkout)
            .expect("invocation");
        Self {
            queue,
            ledger,
            invocation,
            checkout: checkout.to_path_buf(),
        }
    }

    fn request(&self, id: &str) -> Request {
        let mut request = helper::request(id, "p", Class::Suite, 1);
        request.worktree.clone_from(&self.checkout);
        request
            .ask
            .locks
            .insert("artifact".into(), LockMode::Exclusive);
        request
    }

    fn ready(&self, request: &Request, deadline: Instant) -> Job {
        self.ledger
            .register_job(
                request.run.clone(),
                self.invocation.clone(),
                "view".into(),
                deadline,
            )
            .expect("register job");
        self.ledger
            .ready_job(&request.run, &self.invocation)
            .expect("make job ready")
    }

    fn submit(&self, id: &str) -> QueuedJob {
        let request = self.request(id);
        let ready = self.ready(&request, Instant::now() + Duration::from_secs(20));
        self.queue
            .submit_job(request, &ready)
            .expect("publish ready job")
    }
}

fn still_waiting(ticket: QueuedJob) -> QueuedJob {
    let JobAdmission::Waiting { job, reason, .. } = ticket.poll().expect("poll while held") else {
        panic!("the holder must keep its lock");
    };
    assert!(matches!(reason, Schedule::Waits { .. }));
    job
}

fn granted(ticket: QueuedJob) -> AdmittedJob {
    let registration = ticket.registration().clone();
    let JobAdmission::Granted(job) = ticket.poll().expect("poll for grant") else {
        panic!("the lock should be free for this ticket");
    };
    assert_eq!(job.grant().registration, registration);
    job
}

#[test]
fn independent_ready_tickets_publish_before_the_holder_releases() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("queue");
    let f = Fixture::new(dir.path());
    let holder = f
        .queue
        .admit(f.request("holder"), Wait::No, &mut |_| {})
        .expect("hold the lock");
    let first = f.submit("first");
    let second = f.submit("second");
    let scan = f.queue.store.scan().expect("see published tickets");
    assert_eq!(
        scan.tickets
            .iter()
            .map(|entry| Registration {
                run: entry.run.clone(),
                seq: entry.seq
            })
            .collect::<std::collections::BTreeSet<_>>(),
        [first.registration().clone(), second.registration().clone()].into()
    );
    let first = still_waiting(first);
    let second = still_waiting(second);
    holder.release().expect("release the holder");

    let first = granted(first);
    let second = still_waiting(second);
    first.finish_unstarted("fixture complete".into()).unwrap();
    granted(second)
        .finish_unstarted("fixture complete".into())
        .unwrap();
}

#[test]
fn exact_waiting_cancel_fences_a_grant_before_the_owner_polls() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("queue");
    let f = Fixture::new(dir.path());
    let first = f.submit("first");
    let second = f.submit("second");
    assert_eq!(
        f.queue.cancel_job(first.registration()).unwrap().reached,
        Reached::Waiter,
    );

    let second = granted(second);
    second.finish_unstarted("fixture complete".into()).unwrap();
    let JobAdmission::NotRun(stopped) = first.poll().expect("durable non-start") else {
        panic!("an acknowledged cancellation must fence the grant");
    };
    assert!(matches!(stopped.result(), Some(Verdict::NotRun(why)) if why.contains("cancelled")));
}

#[test]
fn a_stale_ticket_cannot_cancel_its_successor_or_its_grant() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("queue");
    let f = Fixture::new(dir.path());
    let request = f.request("leaf");
    let ready = f.ready(&request, Instant::now() + Duration::from_secs(20));
    let first = f.queue.submit_job(request.clone(), &ready).unwrap();
    let stale = first.registration().clone();
    drop(first);
    let second = f.queue.submit_job(request, &ready).unwrap();
    let current = second.registration().clone();
    assert_ne!(current, stale);
    assert!(f.queue.cancel_job(&stale).is_err());

    let mut job = granted(second);
    assert!(f.queue.cancel_job(&stale).is_err());
    assert_eq!(
        f.queue.cancel_job(&current).unwrap().reached,
        Reached::BeforeLaunch,
    );
    assert!(matches!(
        job.launch("view", &["true".into()], |_| panic!("cancelled grant"))
            .unwrap(),
        fast_gate_queue::Launch::Cancelled
    ));
    let stopped = job
        .finish_unstarted("cancelled after grant".into())
        .unwrap();
    assert!(matches!(stopped.result(), Some(Verdict::NotRun(_))));
}

#[test]
fn an_expired_ticket_settles_without_taking_a_free_grant() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("queue");
    let f = Fixture::new(dir.path());
    let request = f.request("leaf");
    let deadline = Instant::now() + Duration::from_secs(2);
    let ready = f.ready(&request, deadline);
    let ticket = f.queue.submit_job(request, &ready).unwrap();
    std::thread::sleep(deadline.saturating_duration_since(Instant::now()));

    let JobAdmission::NotRun(stopped) = ticket.poll().expect("verified non-start") else {
        panic!("the original deadline bounds a published ticket");
    };
    assert!(matches!(stopped.result(), Some(Verdict::NotRun(why)) if why.contains("deadline")));
    assert!(f.queue.store.state(stopped.id()).unwrap().is_none());
}
