use super::*;
use crate::Store;

fn run(name: &str) -> RunId {
    RunId::new(name).unwrap()
}

#[test]
fn an_explicit_stop_or_coordinator_loss_also_fences_the_trigger() {
    for cause in [Close::Stop("signal".into()), Close::CoordinatorLost] {
        let trigger = Registration {
            run: run("leaf"),
            seq: 2,
            ledger_root: None,
        };
        let mut invocation = Invocation::open(
            Registration {
                run: run("parent"),
                seq: 1,
                ledger_root: None,
            },
            "boot".into(),
            (3, 4),
            PathBuf::from("/project"),
            (5, 6),
        );
        assert!(invocation.advance(Move::Close(Close::FailFast(trigger.clone()))));
        assert!(!invocation.stops(&trigger));
        assert!(
            !invocation.advance(Move::Close(Close::FailFast(Registration {
                run: run("sibling"),
                seq: 3,
                ledger_root: None,
            })))
        );
        assert!(invocation.advance(Move::Close(cause)));
        assert!(invocation.stops(&trigger));
    }
}

#[test]
fn coordinator_death_persists_a_fence_on_the_same_invocation() {
    let dir = tempfile::tempdir().unwrap();
    let v1 = Store::at(dir.path()).unwrap();
    let ledger = v1.activate_jobs().unwrap();
    let registration = ledger
        .register_invocation(run("parent"), dir.path())
        .unwrap();
    let mut coordinator = ledger.invocation(&registration).unwrap();

    let mut child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id();
    let birth = procs::start_of(pid).unwrap();
    let a = ledger.admission().unwrap();
    coordinator.coordinator = (pid, birth);
    let path = ledger.invocation_path(&registration.run);
    durable(
        &path,
        atomic::write(&path, &encode(&path, &coordinator).unwrap()).unwrap(),
    )
    .unwrap();
    assert!(ledger.require_open(&a, &registration).is_ok());
    a.release().unwrap();

    assert!(procs::signal_identity(pid, birth, rustix::process::Signal::KILL).unwrap());
    child.wait().unwrap();
    let a = ledger.admission().unwrap();
    assert!(
        ledger
            .require_open(&a, &registration)
            .unwrap_err()
            .cause
            .contains("coordinator is gone")
    );
    a.release().unwrap();
    let ledger = v1.activate_jobs().unwrap();
    let persisted = ledger.invocation(&registration).unwrap();
    assert_eq!(persisted.phase(), &Phase::Closing(Close::CoordinatorLost));
    assert_eq!(persisted.checkout_identity, coordinator.checkout_identity);
}

#[test]
fn a_replaced_checkout_refuses_further_work() {
    let dir = tempfile::tempdir().unwrap();
    let checkout = dir.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let ledger = Store::at(dir.path()).unwrap().activate_jobs().unwrap();
    let registration = ledger
        .register_invocation(run("parent"), &checkout)
        .unwrap();
    std::fs::rename(&checkout, dir.path().join("old")).unwrap();
    std::fs::create_dir(&checkout).unwrap();
    let a = ledger.admission().unwrap();
    assert!(
        ledger
            .require_open(&a, &registration)
            .unwrap_err()
            .cause
            .contains("checkout changed identity")
    );
    let persisted = ledger.invocation(&registration).unwrap();
    assert!(matches!(persisted.phase(), Phase::Closing(Close::Stop(_))));
}

mod recovery {
    use super::*;
    use crate::jobs::lifecycle::Verdict;
    use crate::machine::Machine;
    use crate::model::Limits;
    use crate::{Ask, Cap, Class, Priority, Probe, Queue, Request, Wait};
    use std::time::{Duration, Instant};

    struct Fixture {
        dir: tempfile::TempDir,
        ledger: JobLedger,
        invocation: Registration,
        id: RunId,
    }

    impl Fixture {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let ledger = Store::at(dir.path()).unwrap().activate_jobs().unwrap();
            let invocation = ledger
                .register_invocation(run("parent"), dir.path())
                .unwrap();
            Self {
                dir,
                ledger,
                invocation,
                id: run("job"),
            }
        }

        fn queue(&self, store: Store) -> Queue {
            let mut queue = Queue::new(store, Limits::from_config(&Default::default()).unwrap());
            queue.limits.disk_floor = fastgate_config::amount::Amount::Count(0);
            queue.scopes = false;
            queue.probe = Probe::Fixed(Machine::fixed(8, 32 << 30, 32 << 30));
            queue
        }

        fn request(&self, id: RunId) -> Request {
            Request {
                run: id,
                project: "project".into(),
                target: "job".into(),
                worktree: self.dir.path().into(),
                class: Class::Suite,
                priority: Priority::Normal,
                ask: Ask {
                    threads_min: 1,
                    threads_max: 1,
                    memory: 1 << 30,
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

        fn ready(&self) -> crate::jobs::lifecycle::Job {
            self.ledger
                .register_job(
                    self.id.clone(),
                    self.invocation.clone(),
                    "view".into(),
                    Instant::now() + Duration::from_secs(20),
                )
                .unwrap();
            self.ledger.ready_job(&self.id, &self.invocation).unwrap()
        }

        fn grant(&self) -> crate::jobs::lifecycle::AdmittedJob {
            let ready = self.ready();
            self.queue(self.ledger.store().unwrap())
                .admit_job(self.request(self.id.clone()), &ready, &mut |_| {})
                .unwrap()
        }

        fn publish_nested(
            &self,
            parent: &crate::Lease,
        ) -> (
            crate::model::Lease,
            crate::store::job_grant::CommittedGrant,
            Instant,
        ) {
            let store = &parent.store;
            let job = self.ready();
            let end = job.deadline().unwrap();
            let mut child = parent.record().clone();
            child.ticket.run = self.id.clone();
            child.ticket.parent = Some(parent.record().ticket.registration());
            child.ticket.deadline_tick = Some(job.deadline_tick());
            child
                .ticket
                .needs
                .push(crate::model::CHILD_ALLOCATION.into());
            child.kept = None;

            // Stop at the real publication boundary. The launcher has no cgroup or receipt yet.
            let a = store.admission().unwrap();
            child.ticket.seq = store.next_seq(&a).unwrap();
            a.release().unwrap();
            let prepared = store.stage_grant(&child, &job, end).unwrap();
            let a = store.admission().unwrap();
            let committed = store.install_grant(&a, prepared).unwrap();
            a.release().unwrap();
            let launch = store
                .registered_launch(&child.ticket.registration())
                .unwrap();
            assert_eq!(
                launch.reservation,
                Some(crate::store::reservation::Reservation::Reserved)
            );
            (child, committed, end)
        }

        fn crash_coordinator(&self) {
            let mut child = std::process::Command::new("/bin/sleep")
                .arg("30")
                .spawn()
                .unwrap();
            let pid = child.id();
            let birth = procs::start_of(pid).unwrap();
            let a = self.ledger.admission().unwrap();
            let mut record = self.ledger.invocation(&self.invocation).unwrap();
            record.coordinator = (pid, birth);
            self.ledger.write_invocation(&record).unwrap();
            a.release().unwrap();
            assert!(procs::signal_identity(pid, birth, rustix::process::Signal::KILL).unwrap());
            child.wait().unwrap();
        }

        fn fresh_maintainer(&self) -> JobLedger {
            let opened = Store::at(self.dir.path()).unwrap();
            let ledger = opened.activate_jobs().unwrap();
            ledger.store().unwrap().cleanup();
            ledger
        }

        fn assert_drained(&self, verdict: impl FnOnce(&Verdict) -> bool) {
            let ledger = self.fresh_maintainer();
            let job = ledger.job(&self.id, &self.invocation).unwrap();
            assert!(job.result().is_some_and(verdict), "{job:?}");
            assert_eq!(
                ledger.invocation(&self.invocation).unwrap().phase(),
                &Phase::Drained
            );
            assert!(!ledger.store().unwrap().lease_path(&self.id).exists());
        }
    }

    #[test]
    fn a_crash_after_membership_alone_recovers_as_not_run() {
        let f = Fixture::new();
        let a = f.ledger.admission().unwrap();
        let mut owner = f.ledger.invocation(&f.invocation).unwrap();
        f.ledger.register_member(&a, &mut owner, &f.id).unwrap();
        a.release().unwrap();
        f.crash_coordinator();
        f.assert_drained(|verdict| matches!(verdict, Verdict::NotRun(_)));
    }

    #[test]
    fn a_crash_after_a_grant_before_launch_recovers_as_not_run() {
        let f = Fixture::new();
        let grant = f.grant();
        f.crash_coordinator();
        grant.0.release().unwrap();
        f.assert_drained(|verdict| matches!(verdict, Verdict::NotRun(_)));
    }

    #[test]
    fn a_crashed_invocation_recovers_while_another_sweep_holds_the_prune_lock() {
        let f = Fixture::new();
        let store = f.ledger.store().unwrap();
        let stamp = std::fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(store.dir("pruned"))
            .unwrap();
        let other_sweep = fastgate_home::flock::FileLock::try_exclusive(stamp).unwrap();
        let grant = f.grant();
        f.crash_coordinator();
        grant.0.release().unwrap();

        f.assert_drained(|verdict| matches!(verdict, Verdict::NotRun(_)));
        drop(other_sweep);
    }

    #[test]
    fn nested_publication_crash_recovers_the_unstarted_job_and_its_charge() {
        use crate::store::Liveness;

        let f = Fixture::new();
        let queue = f.queue(f.ledger.store().unwrap());
        let parent = queue
            .admit(f.request(run("enclosing")), Wait::No, &mut |_| {})
            .unwrap();
        let (child, committed, _) = f.publish_nested(&parent);
        let store = &queue.store;
        let path = store.lease_path(&f.id);
        assert_eq!(store.lease_liveness(&path), Liveness::Alive);
        f.crash_coordinator();
        committed.release().unwrap();
        assert_eq!(store.lease_liveness(&path), Liveness::Retiring);
        assert!(
            store
                .scan()
                .unwrap()
                .charged_leases()
                .any(|live| live.lease == child)
        );

        f.assert_drained(|v| matches!(v, Verdict::NotRun(_)));
        let settled = f.ledger.job(&f.id, &f.invocation).unwrap();
        f.assert_drained(|v| matches!(v, Verdict::NotRun(_)));
        assert_eq!(settled, f.ledger.job(&f.id, &f.invocation).unwrap());
        let scan = store.scan().unwrap();
        let charged: Vec<_> = scan.charged_leases().map(|live| &live.lease).collect();
        assert_eq!(charged, vec![parent.record()]);
    }

    #[test]
    fn nested_prelaunch_cancel_persists_not_run_and_releases_the_charge() {
        use crate::store::Liveness;

        let f = Fixture::new();
        let queue = f.queue(f.ledger.store().unwrap());
        let parent = queue
            .admit(f.request(run("enclosing")), Wait::No, &mut |_| {})
            .unwrap();
        let (child, committed, end) = f.publish_nested(&parent);
        let file = queue.store.finish_grant(&f.id, committed, end).unwrap();
        let grant = crate::jobs::lifecycle::AdmittedJob(Box::new(crate::Lease::held(
            &queue,
            child,
            file,
            Duration::ZERO,
            0,
        )));
        let cancel = queue.cancel(&f.id).unwrap();
        assert_eq!(cancel.run, f.id);
        assert_eq!(cancel.reached, crate::steer::Reached::BeforeLaunch);
        assert!(queue.store.cancelled(&grant.grant().registration).unwrap());

        let reason = "cancelled before launch";
        let job = grant.finish_unstarted(reason.into()).unwrap();
        assert_eq!(job.result(), Some(&Verdict::NotRun(reason.into())));
        assert_eq!(job, f.ledger.job(&f.id, &f.invocation).unwrap());
        assert_eq!(
            queue.store.lease_liveness(&queue.store.lease_path(&f.id)),
            Liveness::Dead
        );
        let scan = queue.store.scan().unwrap();
        let charged: Vec<_> = scan.charged_leases().map(|live| &live.lease).collect();
        assert_eq!(charged, vec![parent.record()]);
    }

    #[test]
    fn an_abandoned_reservation_before_the_launch_record_does_not_block_admission() {
        let f = Fixture::new();
        let grant = f.grant();
        let registration = grant.grant().registration;
        let store = f.ledger.store().unwrap();
        let change = store
            .stage_job_launch(
                &registration,
                Some("view"),
                "reserved-before-crash",
                std::time::Instant::now() + std::time::Duration::from_secs(10),
            )
            .unwrap()
            .unwrap();
        let a = store.admission().unwrap();
        let installed = store.commit_open_handoff(&a, change).unwrap();
        assert_eq!(
            store.registered_launch(&registration).unwrap().stage,
            crate::store::Stage::Admitted
        );
        a.release().unwrap();
        installed.sync().unwrap();

        f.crash_coordinator();
        grant.0.release().unwrap();
        let reopened = Store::at(f.dir.path()).unwrap().activate_jobs().unwrap();
        let peer = f
            .queue(reopened.store().unwrap())
            .admit(f.request(run("unrelated")), Wait::No, &mut |_| {})
            .expect("the interrupted handoff cannot block a fresh request");
        peer.release().unwrap();
        reopened.recover_closed();
        let abandoned = reopened.job(&f.id, &f.invocation).unwrap();
        assert!(matches!(abandoned.result(), Some(Verdict::NotRun(_))));
        assert_eq!(
            reopened.invocation(&f.invocation).unwrap().phase(),
            &Phase::Drained
        );
    }

    #[test]
    fn a_crash_after_physical_retirement_recovers_as_unjudged() {
        let f = Fixture::new();
        let grant = f.grant();
        let store = f.ledger.store().unwrap();
        let a = store.admission().unwrap();
        let mut launch = store.launch_record(&f.id).unwrap().unwrap();
        launch.stage = crate::store::Stage::Ended;
        launch.ack = Some(format!("{}+retired.ack", f.id));
        store.write_launch(&a, &f.id, &launch).unwrap();
        a.release().unwrap();
        f.crash_coordinator();
        grant.0.release().unwrap();
        f.assert_drained(|verdict| matches!(verdict, Verdict::Unjudged(_)));
    }

    #[test]
    fn an_uncertain_tree_keeps_its_job_and_physical_lease() {
        let f = Fixture::new();
        let grant = f.grant();
        let store = f.ledger.store().unwrap();
        let a = store.admission().unwrap();
        let mut launch = store.launch_record(&f.id).unwrap().unwrap();
        launch.stage = crate::store::Stage::Running;
        store.write_launch(&a, &f.id, &launch).unwrap();
        a.release().unwrap();
        f.crash_coordinator();
        grant.0.release().unwrap();
        let ledger = f.fresh_maintainer();
        let job = ledger.job(&f.id, &f.invocation).unwrap();
        assert!(job.result().is_none(), "{job:?}");
        assert!(matches!(
            ledger.invocation(&f.invocation).unwrap().phase(),
            Phase::Closing(_)
        ));
        assert!(
            store
                .scan()
                .unwrap()
                .damaged
                .iter()
                .any(|entry| entry.lease && entry.run == f.id.as_str())
        );
    }
}
