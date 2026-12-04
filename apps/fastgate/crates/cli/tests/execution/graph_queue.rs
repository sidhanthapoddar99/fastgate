//! Graph eligibility against real queue admission and supervised job retirement.

use crate::common;

use fastgate_config::{Find, JobId, LoadOptions, amount::Amount};
use fastgate_queue::jobs::lifecycle::{AdmittedJob, Verdict};
use fastgate_queue::machine::Machine;
use fastgate_queue::model::{Limits, Registration};
use fastgate_queue::schedule::{Reason, Verdict as Admission};
use fastgate_queue::store::{JobLedger, Store};
use fastgate_queue::{
    Ask, Cap, Class, Ended, JobAdmission, Launch, Priority, Probe, Queue, QueuedJob, Request,
    RunId, Started,
};
use fastgate_run::session::graph::{Completion, Graph, Observation, State};
use std::path::{Path, PathBuf};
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
    runtime: tempfile::TempDir,
    queue: Queue,
    ledger: JobLedger,
    invocation: Registration,
}

impl Fixture {
    fn new(source: &str, threads: u32, memory: u64) -> Self {
        let checkout = tempfile::tempdir().unwrap();
        let runtime = tempfile::tempdir_in("/dev/shm").unwrap();
        let root = checkout.path();
        std::fs::write(root.join("fastgate.toml"), source).unwrap();
        let mut limits = Limits::from_config(&Default::default()).unwrap();
        limits.reserve_cpu = Amount::Count(0);
        limits.reserve_memory = Some(Amount::Count(0));
        limits.memory_floor = Amount::Count(0);
        limits.disk_floor = Amount::Count(0);
        limits.edit_lane = 0;
        let ledger = Store::at(&runtime.path().join("queue")).unwrap();
        let mut queue = Queue::new(ledger.clone(), limits);
        queue.probe = Probe::Fixed(Machine::fixed(threads, memory, memory));
        queue.cgroups.clear();
        queue.launcher = Some(vec![
            env!("CARGO_BIN_EXE_fastgate").into(),
            "__launch".into(),
        ]);
        let invocation = ledger.register_invocation(RunId::generate(), root).unwrap();
        Self {
            checkout,
            runtime,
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
            fastgate_config::load(&LoadOptions::files_only(Find::Upward(self.path().into())))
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
                    expected_ms: None,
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
                    cmd.current_dir(self.path()).env(
                        fastgate_queue::store::PRIVATE_QUEUE_ENV,
                        self.runtime.path(),
                    );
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
    let prepare_id = JobId::Step("prepare".into());
    let independent = JobId::Part {
        parent: "bundle".into(),
        name: "first".into(),
    };
    assert_eq!(
        ready.len(),
        2,
        "only the producer and independent part are ready"
    );
    assert_eq!(graph.state(&dependent), Some(State::Waiting));
    let mut grants: std::collections::BTreeMap<_, _> = ready
        .into_iter()
        .map(|(id, ticket)| (id, granted(ticket)))
        .collect();
    let prepare = grants.remove(&prepare_id).expect("the producer is ready");
    let first = grants
        .remove(&independent)
        .expect("an independent part is ready");
    let prepare_registration = prepare.grant().registration;
    let first_registration = first.grant().registration;
    let prepare = fixture.start(prepare, "prepare");
    let first = fixture.start(first, "first");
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
    use fastgate_queue::jobs::output::GenerationId;

    let sample = common::Sample::new();
    let lookup = GenerationId::planned(
        Registration {
            run: RunId::new("fake-invocation").unwrap(),
            seq: 1,
            ledger_root: None,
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
    use fastgate_queue::jobs::invocation::Close;
    use fastgate_queue::jobs::output::{JobOutputs, OutputCap, OutputManifest, ReaderRoom};
    use std::num::{NonZeroU32, NonZeroU64};

    let sample = common::Sample::new();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let checkout = disk.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    let runtime = sample.runtime();
    std::fs::create_dir(runtime.join("fastgate")).unwrap();
    let ledger = Store::at(&runtime.join("fastgate/queue")).unwrap();
    let mut limits = Limits::from_config(&Default::default()).unwrap();
    limits.reserve_cpu = Amount::Count(0);
    limits.reserve_memory = Some(Amount::Count(0));
    limits.disk_floor = Amount::Count(0);
    limits.memory_floor = Amount::Count(0);
    limits.edit_lane = 0;
    let mut queue = Queue::new(ledger.clone(), limits);
    queue.probe = Probe::Fixed(Machine::fixed(2, 4 * ASK, 4 * ASK));
    queue.cgroups.clear();
    queue.launcher = Some(vec![
        env!("CARGO_BIN_EXE_fastgate").into(),
        "__launch".into(),
    ]);
    queue.scopes = false;

    let invocation = ledger
        .register_invocation(RunId::generate(), &checkout)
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
                    locks: Default::default(),
                },
                provider_ram: 0,
            },
        )
        .unwrap();
    let ready = ledger.ready_job(&writer, &invocation).unwrap();
    let request = Request {
        run: writer,
        project: "staging-output-verifier".into(),
        worktree: checkout.clone(),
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
        expected_ms: None,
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
"$1" __output-view producer "$2" > root 2> producer-error
IFS= read -r backing < root
mkdir "$backing/studio"
printf witness > "$backing/studio/witness"
if "$1" __output-view reader "$2" > wrong-role 2> wrong-role-error; then exit 9; fi
"#
        .into(),
        "funded-writer".into(),
        env!("CARGO_BIN_EXE_fastgate").into(),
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
    assert!(
        matches!(retired.finished().ended, Ended::Exited(exit) if exit.success()),
        "{:?}: {}",
        retired.finished().ended,
        std::fs::read_to_string(disk.path().join("producer-error")).unwrap_or_default(),
    );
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
            .contains("did not authorize this output use")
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
fn simultaneous_children_of_a_serial_grant_debit_with_and_without_the_hint() {
    if common::guard_off() {
        return;
    }
    let sample = common::Sample::new();
    let root = sample.dir.path();
    std::fs::create_dir(root.join("outside")).unwrap();
    std::fs::write(
        root.join("outer.sh"),
        r#"
set -eu
printf '%s\n' "$FASTGATE_LEASE" > outer-grant
"$1" run first --json > first-result &
first=$!
env -u FASTGATE_LEASE "$1" run second --json > second-result &
second=$!
wait "$first"
wait "$second"
"#,
    )
    .unwrap();
    let bin = serde_json::to_string(env!("CARGO_BIN_EXE_fastgate")).unwrap();
    std::fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"
[share]
cpu = "2"
memory = "2GiB"

[external.serial]
root = "outside"
targets = ["outer"]

[target.outer]
runner = "command"
command = ["sh", "outer.sh", {bin}]

[target.first]
runner = "command"
command = ["sh", "-ec", 'printf "%s\n" "$FASTGATE_LEASE" > first-grant']

[target.second]
runner = "command"
command = ["sh", "-ec", 'printf "%s\n" "$FASTGATE_LEASE" > second-grant']
"#
        ),
    )
    .unwrap();
    let (doc, out) = sample.json(&["run", "outer"]);
    let child_receipts = ["first-result", "second-result"]
        .map(|name| std::fs::read_to_string(root.join(name)).unwrap_or_default());
    assert_eq!(common::code(&out), 0, "{doc}\n{child_receipts:?}");
    assert!(
        doc["diagnostics"]
            .to_string()
            .contains("shared external resources"),
        "{doc}"
    );
    let grants: std::collections::BTreeSet<_> = ["outer-grant", "first-grant", "second-grant"]
        .into_iter()
        .map(|name| std::fs::read_to_string(root.join(name)).unwrap())
        .collect();
    assert_eq!(grants.len(), 3, "{grants:?}");
}

#[test]
fn queue_exec_discovering_an_application_grant_debits_and_respects_no_wait() {
    if common::guard_off() {
        return;
    }
    let sample = common::Sample::new();
    let root = sample.dir.path();
    std::fs::create_dir(root.join("outside")).unwrap();
    std::fs::write(
        root.join("exec-child.sh"),
        r#"
set -eu
trap 'touch release; wait' EXIT
printf '%s\n' "$FASTGATE_LEASE" > outer-grant
"$1" queue exec --run first --memory 128MiB -- sh -ec '
    printf "%s\n" "$FASTGATE_LEASE" > first-grant
    touch started
    while [ ! -f release ]; do sleep .02; done
' > first-result &
first=$!
while [ ! -f started ]; do
    kill -0 "$first" || { wait "$first"; exit 6; }
    sleep .02
done
code=0
env -u FASTGATE_LEASE "$1" queue exec --run second --memory 128MiB --no-wait --json -- touch unwanted > refused || code=$?
test "$code" = 3 && test ! -f unwanted || exit 7
test ! -e release || exit 8
touch release
wait "$first"
env -u FASTGATE_LEASE "$1" queue exec --run second --memory 128MiB -- sh -ec '
    printf "%s\n" "$FASTGATE_LEASE" > second-grant
' > second-result
"#,
    ).unwrap();
    let bin = serde_json::to_string(env!("CARGO_BIN_EXE_fastgate")).unwrap();
    std::fs::write(
        root.join("fastgate.toml"),
        format!(
            r#"
[share]
cpu = "1"
memory = "1GiB"

[external.serial]
root = "outside"
targets = ["outer"]

[target.outer]
runner = "command"
command = ["sh", "exec-child.sh", {bin}]
timeout = "45s"
"#
        ),
    )
    .unwrap();
    let (doc, out) = sample.json(&["run", "outer"]);
    let read = |name| std::fs::read_to_string(root.join(name)).unwrap_or_default();
    assert_eq!(
        common::code(&out),
        0,
        "{doc}\nfirst: {}\nrefused: {}\nsecond: {}",
        read("first-result"),
        read("refused"),
        read("second-result")
    );
    assert_eq!(read("first-grant"), "first\n");
    assert_eq!(read("second-grant"), "second\n");
    assert!(read("refused").contains("FG8004"), "{}", read("refused"));
    assert_ne!(read("outer-grant"), "first\n");
}
pub(super) fn await_prepare_log(
    child: &mut std::process::Child,
    runs: &Path,
    step: &str,
    marker: &str,
) -> Option<PathBuf> {
    let cutoff = Instant::now() + Duration::from_secs(45);
    loop {
        if let Some(log) = prepare_log_at_barrier(runs, step, marker) {
            return Some(log);
        }
        if child.try_wait().unwrap().is_some() || Instant::now() >= cutoff {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn prepare_log_at_barrier(runs: &Path, step: &str, marker: &str) -> Option<PathBuf> {
    std::fs::read_dir(runs)
        .ok()?
        .filter_map(Result::ok)
        .find_map(|project| {
            std::fs::read_dir(project.path())
                .ok()?
                .filter_map(Result::ok)
                .find_map(|run| {
                    let path = run.path().join(format!("step.{step}.log"));
                    let log = std::fs::read_to_string(&path).ok()?;
                    log.lines().any(|line| line == marker).then_some(path)
                })
        })
}
