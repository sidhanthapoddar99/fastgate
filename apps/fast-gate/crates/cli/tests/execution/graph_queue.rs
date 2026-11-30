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
                        temp: None,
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

#[test]
fn the_output_wrapper_never_accepts_environment_as_ownership() {
    use fast_gate_queue::jobs::output::GenerationId;

    let sample = common::Sample::new();
    let lookup = GenerationId::planned(
        Registration {
            run: RunId::new("fake-invocation").unwrap(),
            seq: 1,
        },
        RunId::new("fake-producer").unwrap(),
    );
    let lookup = serde_json::to_string(&lookup).unwrap();
    let out = sample.run_env(
        &["__output-view", "reader", &lookup],
        &[
            ("FASTGATE_LEASE", "fake-producer"),
            ("FASTGATE_OUTPUT_GENERATION", &lookup),
        ],
    );
    assert_eq!(common::code(&out), 3, "{}", common::stderr(&out));
    assert!(out.stdout.is_empty());
    assert!(
        common::stderr(&out).contains("verified enclosing job"),
        "{}",
        common::stderr(&out)
    );
}

#[test]
fn a_funded_writer_proves_only_its_own_output_role() {
    use fast_gate_queue::jobs::invocation::Close;
    use fast_gate_queue::jobs::output::{JobOutputs, OutputCap, OutputManifest, ReaderRoom};
    use std::num::{NonZeroU32, NonZeroU64};

    let sample = common::Sample::new();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let runtime = sample.runtime();
    std::fs::create_dir(runtime.join("fastgate")).unwrap();
    let ledger = Store::at(&runtime.join("fastgate/queue"))
        .unwrap()
        .activate_jobs()
        .unwrap()
        .activate_outputs()
        .unwrap();
    let mut limits = Limits::from_config(&Default::default()).unwrap();
    limits.reserve_cpu = Amount::Count(0);
    limits.reserve_memory = Amount::Count(0);
    limits.disk_floor = Amount::Count(0);
    limits.memory_floor = Amount::Count(0);
    limits.edit_lane = 0;
    let mut queue = Queue::new(ledger.store().unwrap(), limits);
    queue.probe = Probe::Fixed(Machine::fixed(2, 4 * ASK, 4 * ASK));
    queue.cgroups.clear();
    queue.launcher = Some(vec![
        env!("CARGO_BIN_EXE_fast-gate").into(),
        "__launch".into(),
    ]);
    queue.scopes = false;

    let invocation = ledger
        .register_invocation(RunId::generate(), disk.path())
        .unwrap();
    let writer = RunId::generate();
    let reader = RunId::generate();
    for id in [&writer, &reader] {
        ledger
            .register_job(
                id.clone(),
                invocation.clone(),
                "staging assignment".into(),
                Instant::now() + Duration::from_secs(20),
            )
            .unwrap();
    }
    let generation = ledger
        .declare_output(
            &invocation,
            OutputManifest {
                producer: writer.clone(),
                consumers: [reader.clone()].into(),
                logical_root: "studio".into(),
                cap: OutputCap::Disk {
                    bytes: NonZeroU64::new(MIB).unwrap(),
                    backing: disk.path().into(),
                },
                reader: ReaderRoom {
                    threads: NonZeroU32::MIN,
                    memory: NonZeroU64::new(ASK).unwrap(),
                },
                provider_ram: 0,
            },
        )
        .unwrap();
    let ready = ledger.ready_job(&writer, &invocation).unwrap();
    let request = Request {
        run: writer,
        project: "staging-output-verifier".into(),
        worktree: disk.path().into(),
        target: "prepare".into(),
        class: Class::Suite,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory: ASK,
            temp: None,
            locks: Default::default(),
            slots: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        checkout_cap: Cap::default(),
    };
    let mut granted = granted(
        queue
            .submit_job_with_outputs(
                request,
                &ready,
                JobOutputs {
                    produces: Some(&generation),
                    reads: &[],
                },
            )
            .unwrap(),
    );
    let output = granted.fund_output(&generation).unwrap();
    let lookup = serde_json::to_string(&generation).unwrap();
    let argv = [
        "sh".into(),
        "-ec".into(),
        r#"
"$1" __output-view producer "$2" > root
if "$1" __output-view reader "$2" > wrong-role 2> wrong-role-error; then exit 9; fi
"#
        .into(),
        "funded-writer".into(),
        env!("CARGO_BIN_EXE_fast-gate").into(),
        lookup.into(),
    ];
    let Launch::Started(started) = granted
        .launch("staging assignment", &argv, |cmd| {
            cmd.current_dir(disk.path())
                .env("HOME", sample.home.path())
                .env("FASTGATE_HOME", sample.home.path().join("fastgate"))
                .env("FASTGATE_PRIVATE_QUEUE", sample.runtime());
        })
        .unwrap()
    else {
        panic!("the funded writer did not start");
    };
    let retired = granted.retire(*started).unwrap();
    assert!(matches!(retired.finished().ended, Ended::Exited(exit) if exit.success()));
    assert_eq!(
        std::fs::read_to_string(disk.path().join("root"))
            .unwrap()
            .trim(),
        output.path().to_str().unwrap()
    );
    assert!(
        std::fs::read(disk.path().join("wrong-role"))
            .unwrap()
            .is_empty()
    );
    assert!(
        std::fs::read_to_string(disk.path().join("wrong-role-error"))
            .unwrap()
            .contains("output role")
    );
    retired
        .finish(Verdict::Unjudged("fixture has no provider".into()))
        .unwrap();
    ledger
        .close_invocation(&invocation, Close::Stop("fixture ended".into()))
        .unwrap();
    let _ = ledger.drain_invocation(&invocation);
    assert!(matches!(
        ledger.job(&reader, &invocation).unwrap().result(),
        Some(Verdict::NotRun(_))
    ));
    ledger.retire_output(&generation).unwrap();
    ledger.drain_invocation(&invocation).unwrap();
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn the_cli_publishes_before_two_readers_and_can_retire_the_output() {
    let mut sample = common::Sample::new();
    sample.dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    common::git(sample.dir.path(), &["init", "-q", "-b", "main"]);
    let source = r#"
[share]
cpu = "4"

[target.bundle]
runner = "parts"
parts = ["independent", "reader-a", "reader-b"]
prepare-output = { root = "studio", bytes = 4194304 }

[step.prepare]
timeout = "15s"
command = ["sh", "-ec", '''
touch prepare.live
until test -f independent.live; do sleep .02; done
mkdir "$FASTGATE_RUN_DIR/studio"
printf expected > "$FASTGATE_RUN_DIR/studio/witness"
dd if=/dev/zero of="$FASTGATE_RUN_DIR/studio/payload" bs=1024 count=512 status=none
''']

[target.independent]
runner = "command"
selection = "opt-in"
timeout = "15s"
command = ["sh", "-ec", '''
touch independent.live
until test -f prepare.live; do sleep .02; done
''']

[target.reader-a]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
timeout = "15s"
command = ["sh", "-ec", '''
test "$(cat "$FASTGATE_RUN_DIR/studio/witness")" = expected
test "$(wc -c < "$FASTGATE_RUN_DIR/studio/payload")" = 524288
if (printf changed > "$FASTGATE_RUN_DIR/studio/witness") 2>/dev/null; then exit 7; fi
test -n "$FASTGATE_OUTPUT_GENERATION"
test "$FASTGATE_RUN_DIR" != "$FASTGATE_LOCAL_RUN_DIR"
size=32
if test -f exceed-scratch; then size=64; fi
dd if=/dev/zero of="$FASTGATE_LOCAL_RUN_DIR/projection" bs=1M count="$size" status=none
sleep .35
touch reader-a.ok
''']

[target.reader-b]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
timeout = "15s"
command = ["sh", "-ec", '''
test "$(cat "$FASTGATE_RUN_DIR/studio/witness")" = expected
touch reader-b.ok
''']
"#;
    let root = sample.dir.path();
    std::fs::write(root.join("fast-gate.toml"), source).unwrap();
    // The second publication uses history. The combined disk allocation is less
    // than three copies of the payload, so it cannot also fund the provider.
    for _ in 0..2 {
        let (doc, out) = sample.json(&["run", "bundle"]);
        assert_eq!(common::code(&out), 0, "{doc}");
        assert_eq!(doc["cases"]["passed"], 3, "{doc}");
        assert_eq!(doc["steps"][0]["name"], "prepare", "{doc}");
        assert_eq!(doc["steps"][0]["passed"], true, "{doc}");
        for marker in [
            "prepare.live",
            "independent.live",
            "reader-a.ok",
            "reader-b.ok",
        ] {
            std::fs::remove_file(root.join(marker)).unwrap();
        }
        assert_eq!(
            std::fs::read_dir(root.join(".fastgate-outputs"))
                .unwrap()
                .count(),
            0
        );
    }
    std::fs::write(root.join("exceed-scratch"), []).unwrap();
    let (doc, out) = sample.json(&["run", "bundle"]);
    assert_eq!(common::code(&out), 3, "{doc}");
    assert_eq!(doc["cases"]["failed"], 0, "{doc}");
    let diagnostic = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|diagnostic| {
            diagnostic["cause"]
                .as_str()
                .is_some_and(|cause| cause.contains("runner scratch memory cap exceeded"))
        });
    assert!(diagnostic.is_some(), "{doc}");
    assert_eq!(
        std::fs::read_dir(root.join(".fastgate-outputs"))
            .unwrap()
            .count(),
        0
    );
}
