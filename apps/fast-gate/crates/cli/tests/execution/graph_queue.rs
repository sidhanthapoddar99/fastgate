//! Graph eligibility against real queue admission and supervised job retirement.

use crate::common;

use fast_gate_config::{Find, JobId, LoadOptions, amount::Amount};
use fast_gate_queue::jobs::lifecycle::{AdmittedJob, Verdict};
use fast_gate_queue::machine::Machine;
use fast_gate_queue::model::{Limits, Registration};
use fast_gate_queue::schedule::{Reason, Verdict as Admission};
use fast_gate_queue::store::{JobLedger, Store};
use fast_gate_queue::{
    Ask, Cap, Class, Ended, JobAdmission, Launch, Priority, Probe, Queue, QueuedJob, Request,
    RunId, Started,
};
use fast_gate_run::session::graph::{Completion, Graph, Observation, State};
use std::path::Path;
use std::time::{Duration, Instant};

const MIB: u64 = 1 << 20;
const ASK: u64 = 128 * MIB;
const CONFIG: &str = r#"
[target.bundle]
runner = 'parts'
parts = ['first', 'second']
[target.first]
runner = 'command'
selection = 'opt-in'
command = ['true']
[target.second]
runner = 'command'
selection = 'opt-in'
command = ['true']
"#;

struct Fixture {
    checkout: tempfile::TempDir,
    _runtime: tempfile::TempDir,
    queue: Queue,
    ledger: JobLedger,
    invocation: Registration,
}

impl Fixture {
    fn new(source: &str, threads: u32, memory: u64) -> Self {
        let checkout = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir_in("/dev/shm").unwrap();
        let root = checkout.path();
        std::fs::write(root.join("fast-gate.toml"), source).unwrap();
        let mut limits = Limits::from_config(&Default::default()).unwrap();
        limits.reserve_cpu = Amount::Count(0);
        limits.reserve_memory = Amount::Count(0);
        limits.memory_floor = Amount::Count(0);
        limits.disk_floor = Amount::Count(0);
        limits.edit_lane = 0;
        let ledger = Store::at(&runtime.path().join("queue"))
            .unwrap()
            .activate_jobs()
            .unwrap();
        let mut queue = Queue::new(ledger.store().unwrap(), limits);
        queue.probe = Probe::Fixed(Machine::fixed(threads, memory, memory));
        queue.cgroups.clear();
        queue.launcher = Some(vec![
            env!("CARGO_BIN_EXE_fast-gate").into(),
            "__launch".into(),
        ]);
        let invocation = ledger.register_invocation(RunId::generate(), root).unwrap();
        Self {
            checkout,
            _runtime: runtime,
            queue,
            ledger,
            invocation,
        }
    }

    fn path(&self) -> &Path {
        self.checkout.path()
    }

    fn graph(&self) -> Graph<Registration> {
        let config =
            fast_gate_config::load(&LoadOptions::files_only(Find::Upward(self.path().into())))
                .unwrap()
                .config;
        Graph::select(&config.graph, &["bundle".into()], None, true).unwrap()
    }

    fn submit(&self) -> QueuedJob {
        let id = RunId::generate();
        let deadline = Instant::now() + Duration::from_secs(20);
        self.ledger
            .register_job(id.clone(), self.invocation.clone(), "view".into(), deadline)
            .unwrap();
        let ready = self.ledger.ready_job(&id, &self.invocation).unwrap();
        self.queue
            .submit_job(
                Request {
                    run: id,
                    project: "parallel-parts".into(),
                    worktree: self.path().into(),
                    target: "graph job fixture".into(),
                    class: Class::Suite,
                    priority: Priority::Normal,
                    ask: Ask {
                        threads_min: 1,
                        threads_max: 1,
                        memory: ASK,
                        slots: Default::default(),
                        locks: Default::default(),
                        alone: false,
                    },
                    cap: Cap::default(),
                    checkout_cap: Cap::default(),
                },
                &ready,
            )
            .unwrap()
    }

    fn start(&self, mut job: AdmittedJob, label: &str) -> (AdmittedJob, Box<Started>) {
        let start = job
            .launch(
                "view",
                &[
                    "sh".into(),
                    "-c".into(),
                    r#"
if [ "$1" = second ] && [ -f prepare.started ]; then
    test "$(cat prepare.output)" = prepare || exit 9
fi
printf '%s\n' "$1" > "$1.pending"
cat /proc/self/cgroup > "$1.scope"
touch "$1.started"
while [ ! -f "$1.release" ]; do sleep .02; done
"#
                    .into(),
                    "graph-fixture".into(),
                    label.into(),
                ],
                |cmd| {
                    cmd.current_dir(self.path());
                },
            )
            .unwrap();
        let Launch::Started(started) = start else {
            panic!("the queue cancelled a ready fixture");
        };
        wait_until(|| self.path().join(format!("{label}.started")).exists());
        self.check_scope(&job, label);
        (job, started)
    }

    fn check_scope(&self, job: &AdmittedJob, label: &str) {
        if common::guard_off() {
            return;
        }

        let scope = self
            .queue
            .store
            .launch_record(&job.grant().registration.run)
            .unwrap()
            .unwrap()
            .slice_dir
            .expect("guarded scope");
        let actual = std::fs::read_to_string(self.path().join(format!("{label}.scope"))).unwrap();
        assert!(
            actual
                .lines()
                .filter_map(|line| line.strip_prefix("0::"))
                .any(|path| Path::new(path)
                    .components()
                    .any(|part| part.as_os_str() == scope.file_name().unwrap())),
            "{actual}"
        );
    }

    fn publish(&self, label: &str) {
        let pending = self.path().join(format!("{label}.pending"));
        assert_eq!(
            std::fs::read_to_string(&pending).unwrap(),
            format!("{label}\n")
        );
        std::fs::rename(pending, self.path().join(format!("{label}.output"))).unwrap();
    }

    fn retire(&self, (job, started): (AdmittedJob, Box<Started>), label: &str) {
        std::fs::write(self.path().join(format!("{label}.release")), []).unwrap();
        let retired = job.retire(*started).unwrap();
        assert!(matches!(retired.finished().ended, Ended::Exited(exit) if exit.success()));
        assert_eq!(retired.finished().left, 0);
        self.publish(label);
        assert_eq!(
            retired.finish(Verdict::Pass).unwrap().result(),
            Some(&Verdict::Pass)
        );
    }
}

fn wait_until(mut yes: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    while !yes() {
        assert!(
            Instant::now() < deadline,
            "the guarded fixture did not reach its barrier"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn granted(job: QueuedJob) -> AdmittedJob {
    let registration = job.registration().clone();
    match job.poll().unwrap() {
        JobAdmission::Granted(job) => {
            assert_eq!(job.grant().registration, registration);
            job
        }
        JobAdmission::Waiting { reason, .. } => panic!("expected room: {reason:?}"),
        JobAdmission::NotRun(job) => panic!("expected a live job: {job:?}"),
    }
}

#[test]
fn ready_parts_take_distinct_grants_and_wait_on_the_constraining_resource() {
    for (threads, memory, tight) in [
        (2, 3 * ASK, None),
        (1, 3 * ASK, Some("cpu")),
        (2, 3 * ASK / 2, Some("ram")),
    ] {
        let fixture = Fixture::new(CONFIG, threads, memory);
        let mut graph = fixture.graph();
        let mut jobs = Vec::new();
        graph
            .submit_ready(|id| {
                let job = fixture.submit();
                let handle = job.registration().clone();
                jobs.push((id.clone(), job));
                Ok::<_, ()>(handle)
            })
            .unwrap();
        let [(first_id, first), (second_id, second)] = jobs.try_into().expect("two ready jobs");
        let first_registration = first.registration().clone();
        let second_registration = second.registration().clone();
        assert_ne!(first_registration, second_registration);
        let scan = fixture.queue.store.scan().unwrap();
        assert_eq!(scan.tickets.len(), 2, "both tickets are already published");
        assert!(scan.leases.is_empty(), "no ticket has polled for a grant");
        let first = fixture.start(granted(first), "first");
        let second = start_second(&fixture, first, second, tight);
        fixture.retire(second, "second");
        graph
            .observe(
                &first_id,
                first_registration,
                Observation::Finished(Completion::Passed),
            )
            .unwrap();
        graph
            .observe(
                &second_id,
                second_registration,
                Observation::Finished(Completion::Passed),
            )
            .unwrap();
        fixture
            .ledger
            .drain_invocation(&fixture.invocation)
            .unwrap();
    }
}

fn start_second(
    fixture: &Fixture,
    first: (AdmittedJob, Box<Started>),
    second: QueuedJob,
    tight: Option<&str>,
) -> (AdmittedJob, Box<Started>) {
    let registration = second.registration().clone();
    if let Some(tight) = tight {
        let JobAdmission::Waiting { job, reason, .. } = second.poll().unwrap() else {
            panic!("the second part must wait on {tight}");
        };
        assert_eq!(job.registration(), &registration);
        assert!(
            matches!(
                (&reason, tight),
                (
                    Admission::Waits {
                        reason: Reason::Threads { .. },
                        ..
                    },
                    "cpu"
                ) | (
                    Admission::Waits {
                        reason: Reason::Floor { .. },
                        ..
                    },
                    "ram"
                )
            ),
            "{reason:?}"
        );
        fixture.retire(first, "first");
        fixture.start(granted(job), "second")
    } else {
        let second = fixture.start(granted(second), "second");
        let first_scope = std::fs::read(fixture.path().join("first.scope")).unwrap();
        let second_scope = std::fs::read(fixture.path().join("second.scope")).unwrap();
        if !common::guard_off() {
            assert_ne!(first_scope, second_scope);
        }
        fixture.retire(first, "first");
        second
    }
}

#[test]
fn the_real_prepare_job_unlocks_its_consumer_after_verified_output_and_retirement() {
    let config = CONFIG.replace(
        "[target.second]",
        "[step.prepare]\ncommand = ['true']\n[target.second]\nneeds = ['prepare']",
    );
    let fixture = Fixture::new(&config, 2, 3 * ASK);
    let mut graph = fixture.graph();
    let dependent = JobId::Part {
        parent: "bundle".into(),
        name: "second".into(),
    };
    let mut ready = Vec::new();
    graph
        .submit_ready(|id| {
            let job = fixture.submit();
            let handle = job.registration().clone();
            ready.push((id.clone(), job));
            Ok::<_, ()>(handle)
        })
        .unwrap();
    let [(prepare_id, prepare), (independent, first)] =
        ready.try_into().expect("step and first sibling");
    assert_eq!(prepare_id, JobId::Step("prepare".into()));
    assert_eq!(graph.state(&dependent), Some(State::Waiting));
    let prepare_registration = prepare.registration().clone();
    let first_registration = first.registration().clone();
    let prepare = fixture.start(granted(prepare), "prepare");
    let first = fixture.start(granted(first), "first");
    assert!(fixture.path().join("prepare.pending").is_file());
    assert!(!fixture.path().join("prepare.output").exists());
    graph
        .submit_ready(|_| -> Result<Registration, ()> {
            panic!("the dependent cannot be submitted while the step is live")
        })
        .unwrap();
    fixture.retire(prepare, "prepare");
    graph
        .observe(
            &prepare_id,
            prepare_registration,
            Observation::Finished(Completion::Passed),
        )
        .unwrap();
    let mut consumer = Vec::new();
    graph
        .submit_ready(|id| {
            assert_eq!(id, &dependent);
            let job = fixture.submit();
            let handle = job.registration().clone();
            consumer.push(job);
            Ok::<_, ()>(handle)
        })
        .unwrap();
    let second = consumer.pop().expect("published consumer");
    let second_registration = second.registration().clone();
    let second = fixture.start(granted(second), "second");
    fixture.retire(first, "first");
    fixture.retire(second, "second");
    graph
        .observe(
            &independent,
            first_registration,
            Observation::Finished(Completion::Passed),
        )
        .unwrap();
    graph
        .observe(
            &dependent,
            second_registration,
            Observation::Finished(Completion::Passed),
        )
        .unwrap();
    fixture
        .ledger
        .drain_invocation(&fixture.invocation)
        .unwrap();
}
