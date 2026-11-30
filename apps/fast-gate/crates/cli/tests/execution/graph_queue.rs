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
use std::path::{Path, PathBuf};
use std::process::Command;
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
    use fast_gate_queue::jobs::output::GenerationId;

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
    use fast_gate_queue::jobs::invocation::Close;
    use fast_gate_queue::jobs::output::{JobOutputs, OutputCap, OutputManifest, ReaderRoom};
    use std::num::{NonZeroU32, NonZeroU64};

    let sample = common::Sample::new();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let checkout = disk.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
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
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn the_cli_publishes_before_two_readers_and_can_retire_the_output() {
    let mut sample = common::Sample::new();
    sample.dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    common::git(sample.dir.path(), &["init", "-q", "-b", "main"]);
    let queue_disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let source = r#"
[share]
cpu = "4"

[target.bundle]
runner = "parts"
parts = ["independent", "reader-a", "reader-b"]
prepare-output = { root = "studio", bytes = 4194304, producer-private = ["private"] }

[step.prepare]
timeout = "15s"
command = ["sh", "-ec", '''
touch private/prepare.live
until test -f independent.live; do sleep .02; done
mkdir -p "$FASTGATE_RUN_DIR/studio"
printf expected > "$FASTGATE_RUN_DIR/studio/witness"
dd if=/dev/zero of="$FASTGATE_RUN_DIR/studio/payload" bs=1024 count=512 status=none
''']

[target.independent]
runner = "command"
selection = "opt-in"
timeout = "15s"
command = ["sh", "-ec", '''
touch independent.live
until test -f private/prepare.live; do sleep .02; done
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
printf "reader-a finished\n"
''']

[target.reader-b]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
timeout = "15s"
command = ["sh", "-ec", '''
test "$(cat "$FASTGATE_RUN_DIR/studio/witness")" = expected
printf "reader-b finished\n"
''']
"#;
    let root = sample.dir.path();
    std::fs::write(root.join("fast-gate.toml"), source).unwrap();
    std::fs::write(root.join("independent.live"), []).unwrap();
    let (proof, code) = stage_command(
        &sample,
        queue_disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    std::fs::remove_file(root.join("independent.live")).unwrap();
    std::fs::remove_file(root.join("private/prepare.live")).unwrap();
    // The second publication uses history. The combined disk allocation is less
    // than three copies of the payload, so it cannot also fund the provider.
    for _ in 0..2 {
        let (doc, code) = stage_command(&sample, queue_disk.path(), &["run", "bundle"], false);
        assert_eq!(code, 0, "{doc}");
        assert_eq!(doc["cases"]["passed"], 3, "{doc}");
        assert_eq!(doc["steps"][0]["name"], "prepare", "{doc}");
        assert_eq!(doc["steps"][0]["passed"], true, "{doc}");
        clear_stage_markers(root);
        assert!(output_backing_empty(queue_disk.path()));
    }
    std::fs::write(root.join("exceed-scratch"), []).unwrap();
    assert_learned_scratch_stop(&sample, queue_disk.path());
    clear_stage_markers(root);
    let (doc, code) = stage_command(&sample, queue_disk.path(), &["run", "bundle"], false);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
}

fn clear_stage_markers(root: &Path) {
    for marker in ["private/prepare.live", "independent.live"] {
        std::fs::remove_file(root.join(marker)).unwrap();
    }
}

fn output_backing_empty(queue_disk: &Path) -> bool {
    let active = queue_disk.join("fastgate/queue");
    std::fs::read_dir(active).unwrap().flatten().all(|entry| {
        std::fs::read_dir(entry.path().join(".fastgate-outputs"))
            .map_or(true, |mut entries| entries.next().is_none())
    })
}

fn assert_learned_scratch_stop(sample: &common::Sample, queue_disk: &Path) {
    let (doc, code) = stage_command(sample, queue_disk, &["run", "bundle"], false);
    assert_eq!(code, 3, "{doc}");
    assert_eq!(doc["cases"]["failed"], 0, "{doc}");
    assert!(
        doc["diagnostics"]
            .to_string()
            .contains("runner scratch memory cap exceeded"),
        "{doc}"
    );
    assert!(output_backing_empty(queue_disk));
}

fn stage_command(
    sample: &common::Sample,
    queue: &Path,
    args: &[&str],
    plant_write: bool,
) -> (serde_json::Value, i32) {
    run_stage(&mut sample.command(), queue, args, plant_write)
}

fn run_stage(
    command: &mut Command,
    queue: &Path,
    args: &[&str],
    plant_write: bool,
) -> (serde_json::Value, i32) {
    let out = command
        .args(args)
        .arg("--json")
        .env("FASTGATE_PRIVATE_QUEUE", queue)
        .env("PATH", "/usr/bin:/bin")
        .env(
            "FIXTURE_OUTSIDE_WRITE",
            if plant_write { "yes" } else { "no" },
        )
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&out.stdout);
    let doc = serde_json::from_slice(&out.stdout).unwrap_or_else(|why| {
        panic!(
            "{why}: {shown}, stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    (doc, common::code(&out))
}

#[test]
#[ignore = "requires Linux Landlock, a guarded strace and local queue disk"]
fn a_prepare_audit_names_outside_writes_and_requires_the_exact_plan() {
    let sample = common::Sample::new();
    let checkout = sample.dir.path();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let outside = checkout.join("outside");
    std::fs::write(&outside, "old").unwrap();
    let config = r#"
[target.bundle]
runner = "parts"
parts = ["reader"]
prepare-output = { root = "studio", bytes = 4194304, producer-private = ["permitted"], producer-private-files = ["permitted.lock"] }

[step.prepare]
command = ["sh", "-ec", '''
mkdir -p "$FASTGATE_RUN_DIR/studio"
printf locked > permitted.lock
printf verified > "$FASTGATE_RUN_DIR/studio/marker"
if test -e signal-prepare; then kill -TERM "$$"; fi
if [ "$FIXTURE_OUTSIDE_WRITE" = yes ]; then
    (printf blocked > outside) || true
    /usr/bin/chmod 600 outside
    exit 9
fi
''']

[target.reader]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
command = ["sh", "-ec", "test -f \"$FASTGATE_RUN_DIR/studio/marker\""]
"#;
    let file = checkout.join("fast-gate.toml");
    std::fs::write(&file, config).unwrap();
    let (serial, code) = stage_command(&sample, disk.path(), &["run", "bundle"], false);
    assert_eq!(code, 0, "{serial}");
    assert!(
        serial["diagnostics"].to_string().contains("--prepare"),
        "{serial}"
    );
    let (denied, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "bundle", "--prepare"],
        true,
    );
    assert_eq!(code, 3, "{denied}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "old");
    assert!(
        denied["diagnostics"]
            .to_string()
            .contains(&outside.display().to_string()),
        "{denied}"
    );
    assert_retained_write_trace(&denied);
    let (clean, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{clean}");
    let run_dir = Path::new(clean["log"].as_str().unwrap());
    assert!(!run_dir.join("step.prepare.strace").exists());

    assert_obsolete_prepare_proofs(&sample, disk.path());

    let (denied, code) = stage_command(&sample, disk.path(), &["run", "bundle"], true);
    assert_eq!(code, 3, "{denied}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "old");
    assert_prepare_failure(&denied, "prepare step `prepare` exited with status 9");

    let marker = checkout.join("signal-prepare");
    std::fs::write(&marker, []).unwrap();
    let (signaled, code) = stage_command(&sample, disk.path(), &["run", "bundle"], false);
    assert_eq!(code, 3, "{signaled}");
    assert_prepare_failure(
        &signaled,
        "prepare step `prepare` was killed by signal 15 (SIGTERM)",
    );
    std::fs::remove_file(marker).unwrap();
    std::fs::write(&file, config.replace("printf verified", "printf different")).unwrap();
    let (changed, code) = stage_command(&sample, disk.path(), &["run", "bundle"], false);
    assert_eq!(code, 0, "{changed}");
    assert!(
        changed["diagnostics"].to_string().contains("--prepare"),
        "{changed}"
    );
}

fn assert_obsolete_prepare_proofs(sample: &common::Sample, disk: &Path) {
    let proofs = prepare_proofs(sample);
    let [proof] = proofs.as_slice() else {
        panic!("expected one prepare proof, found {proofs:?}");
    };
    let current = std::fs::read(proof).unwrap();
    for obsolete in [
        b"prepare writes verified\n".as_slice(),
        b"prepare writes verified v2\n".as_slice(),
    ] {
        std::fs::write(proof, obsolete).unwrap();
        let (stale, code) = stage_command(sample, disk, &["run", "bundle"], false);
        assert_eq!(code, 0, "{stale}");
        assert!(
            stale["diagnostics"].to_string().contains("--prepare"),
            "{stale}"
        );
    }
    std::fs::write(proof, current).unwrap();
}

fn prepare_proofs(sample: &common::Sample) -> Vec<PathBuf> {
    std::fs::read_dir(sample.home.path().join("fastgate/cache"))
        .into_iter()
        .flatten()
        .flat_map(|project| std::fs::read_dir(project.unwrap().path()).unwrap())
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .as_encoded_bytes()
                .starts_with(b"prepare-writes-")
        })
        .collect()
}

#[test]
#[ignore = "requires Linux Landlock, guarded strace, Python 3 and local queue disk"]
fn a_prepare_audit_tracks_fchdir_and_unix_socket_pair_annotations() {
    let sample = common::Sample::new();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    std::fs::write(
        sample.dir.path().join("fast-gate.toml"),
        r#"
[target.bundle]
runner = "parts"
parts = ["reader"]
prepare-output = { root = "studio", bytes = 4194304 }

[step.prepare]
command = ["sh", "-ec", '''
mkdir -p "$FASTGATE_RUN_DIR/studio"
printf verified > "$FASTGATE_RUN_DIR/studio/source"
/usr/bin/python3 -I -B - <<'PYTHON'
import os
import socket

fd = os.open(os.environ["FASTGATE_RUN_DIR"] + "/studio", os.O_RDONLY)
os.fchdir(fd)
os.close(fd)
os.rename("source", "marker")

left, right = socket.socketpair()
with left, right:
    assert os.write(left.fileno(), b"proof") == 5
    assert os.read(right.fileno(), 5) == b"proof"

if os.environ["FIXTURE_OUTSIDE_WRITE"] == "yes":
    with socket.socket(socket.AF_UNIX) as listener:
        try:
            listener.bind("named.sock")
        except PermissionError:
            pass
        else:
            os.unlink("named.sock")
PYTHON
''']

[target.reader]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/studio/marker")" = verified']
"#,
    )
    .unwrap();

    let args = ["audit", "bundle", "--prepare"];
    let (refused, code) = stage_command(&sample, disk.path(), &args, true);
    assert_eq!(code, 3, "{refused}");
    let step_log = prepare_step_log(&refused);
    assert!(
        refused["diagnostics"]
            .to_string()
            .contains("the prepare write trace is incomplete"),
        "{refused}\n{}",
        std::fs::read_to_string(&step_log).unwrap()
    );
    assert!(prepare_proofs(&sample).is_empty());
    let events = std::fs::read_to_string(step_log.with_extension("strace")).unwrap();
    assert!(
        events
            .lines()
            .any(|line| line.contains(" fchdir(") && line.contains("= 0"))
    );
    assert!(events.lines().any(|line| {
        line.contains(" write(") && line.contains("<UNIX-STREAM:[") && line.contains("->")
    }));
    assert!(
        events
            .lines()
            .any(|line| line.contains(" bind(") && line.contains("named.sock"))
    );

    let (verified, code) = stage_command(&sample, disk.path(), &args, false);
    assert_eq!(code, 0, "{verified}");
    assert_eq!(prepare_proofs(&sample).len(), 1);
    let (ran, code) = stage_command(&sample, disk.path(), &["run", "bundle"], false);
    assert_eq!(code, 0, "{ran}");
    assert_eq!(ran["cases"]["passed"], 1, "{ran}");
}

fn single_prepare(sample: &common::Sample, body: &str) {
    let config = format!(
        r#"
[target.bundle]
runner = "parts"
parts = ["reader"]
prepare-output = {{ root = "studio", bytes = 4194304 }}

[step.prepare]
command = ["sh", "-ec", '''
printf prepared > "$FASTGATE_RUN_DIR/studio/marker"
{body}
''']

[target.reader]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
command = ["true"]
"#
    );
    std::fs::write(sample.dir.path().join("fast-gate.toml"), config).unwrap();
}

#[test]
#[ignore = "requires Linux Landlock, guarded strace, Python 3 and local queue disk"]
fn a_prepare_audit_refuses_a_denied_write_through_a_removed_cwd_alias() {
    let sample = common::Sample::new();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let outside = sample.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("victim"), "untouched").unwrap();
    single_prepare(
        &sample,
        r#"
/usr/bin/python3 -I -B - <<'PYTHON'
import os

outside = os.path.abspath("outside")
stage = os.environ["FASTGATE_RUN_DIR"] + "/studio"
os.chdir(stage)
os.symlink(outside, "alias")
os.chdir("alias")
try:
    os.truncate("victim", 0)
except PermissionError:
    pass
else:
    raise AssertionError("expected the write to be denied")
os.chdir(stage)
os.unlink("alias")
PYTHON
"#,
    );
    let (report, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(code, 3, "{report}");
    let diagnostic = report["diagnostics"][0]["cause"].as_str().unwrap();
    assert!(
        diagnostic.contains("could not verify a write through changed path"),
        "{report}"
    );
    assert!(diagnostic.contains("/studio/alias"), "{report}");
    assert_eq!(
        std::fs::read_to_string(outside.join("victim")).unwrap(),
        "untouched"
    );
    assert!(prepare_proofs(&sample).is_empty());
}

#[test]
#[ignore = "requires Linux Landlock, guarded strace, Python 3 and local queue disk"]
fn a_prepare_audit_refuses_metadata_from_a_shared_descriptor_table() {
    let sample = common::Sample::new();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    single_prepare(
        &sample,
        r#"
/usr/bin/python3 -I -B - <<'PYTHON'
import os
import threading

ready = threading.Event()
stop = threading.Event()
def peer():
    ready.set()
    stop.wait()

fd = os.open(os.environ["FASTGATE_RUN_DIR"] + "/studio/marker", os.O_RDONLY)
if os.environ["FIXTURE_OUTSIDE_WRITE"] == "yes":
    thread = threading.Thread(target=peer)
    thread.start()
    ready.wait()
    try:
        os.fchmod(fd, 0o600)
    finally:
        stop.set()
        thread.join()
else:
    os.fchmod(fd, 0o600)
os.close(fd)
PYTHON
"#,
    );
    let args = ["audit", "bundle", "--prepare"];
    let (refused, code) = stage_command(&sample, disk.path(), &args, true);
    assert_eq!(code, 3, "{refused}");
    assert!(
        refused["diagnostics"]
            .to_string()
            .contains("the prepare write trace is incomplete"),
        "{refused}"
    );
    assert!(prepare_proofs(&sample).is_empty());
    let events =
        std::fs::read_to_string(prepare_step_log(&refused).with_extension("strace")).unwrap();
    assert!(events.contains("CLONE_FILES"));
    assert!(events.contains("fchmod("));
    let (private, code) = stage_command(&sample, disk.path(), &args, false);
    assert_eq!(code, 0, "{private}");
    assert_eq!(prepare_proofs(&sample).len(), 1);
}

fn prepare_step_log(report: &serde_json::Value) -> PathBuf {
    report["diagnostics"][0]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .find_map(|note| note.strip_prefix("See the step log at "))
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("missing step log in {report}"))
}

fn assert_retained_write_trace(report: &serde_json::Value) {
    use std::os::unix::fs::PermissionsExt;

    let step_log = prepare_step_log(report);
    let raw = step_log.with_extension("strace");
    assert!(
        std::fs::read_to_string(step_log)
            .unwrap()
            .contains("Raw write trace:")
    );
    assert_eq!(raw.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    let events = std::fs::read_to_string(raw).unwrap();
    assert!(
        events
            .lines()
            .any(|line| { line.contains("\"outside\"") && line.contains("= -1 EACCES") }),
        "{events}"
    );
}

fn assert_prepare_failure(doc: &serde_json::Value, cause: &str) {
    let diagnostic = &doc["diagnostics"][0];
    assert_eq!(diagnostic["code"], "FG8011", "{doc}");
    assert_eq!(diagnostic["cause"], cause, "{doc}");
    let notes = diagnostic["notes"].to_string();
    assert!(
        notes.contains("A denied write is one possible cause"),
        "{doc}"
    );
    assert!(notes.contains("fast-gate audit bundle --prepare"), "{doc}");
}

#[test]
fn declared_checkout_prepare_writes_keep_the_producer_and_reader_serial() {
    let sample = common::Sample::new();
    let root = sample.dir.path();
    std::fs::write(
        root.join("fast-gate.toml"),
        r#"
[target.bundle]
runner = "parts"
parts = ["reader"]
prepare-output = { root = "studio", bytes = 4194304 }

[step.prepare]
outputs = ["shared/value"]
command = ["sh", "-ec", '''
mkdir -p shared "$FASTGATE_RUN_DIR/studio"
printf '%s' "$FIXTURE_SIDE" > shared/value
printf '%s' "$FIXTURE_SIDE" > "$FASTGATE_RUN_DIR/studio/value"
touch "$FIXTURE_SIDE.wrote"
''']

[target.reader]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
timeout = "15s"
command = ["sh", "-ec", '''
touch "$FIXTURE_SIDE.reading"
if test "$FIXTURE_SIDE" = first; then
    until test -f release; do sleep .02; done
fi
test "$(cat shared/value)" = "$FIXTURE_SIDE"
''']
"#,
    )
    .unwrap();
    let start = |side| {
        sample
            .command()
            .args(["run", "bundle", "--json"])
            .env("FIXTURE_SIDE", side)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = start("first");
    wait_until(|| root.join("first.reading").exists());
    let held = std::fs::File::open(
        common::scratch_runtime(sample.home.path()).join("fastgate/scratch/.shared-outputs.lock"),
    );
    let locked = held
        .as_ref()
        .is_ok_and(|file| matches!(file.try_lock(), Err(std::fs::TryLockError::WouldBlock)));
    drop(held);
    let second = start("second");
    // Release the first reader regardless of the assertion so the fixture drains.
    std::thread::sleep(Duration::from_millis(750));
    let replaced = root.join("second.wrote").exists();
    std::fs::write(root.join("release"), []).unwrap();
    assert!(locked, "the serial reader must hold the shared output lock");
    assert!(
        !replaced,
        "a second prepare replaced a live reader's output"
    );
    assert_serial_prepare_outcome(first.wait_with_output().unwrap());
    let out = second.wait_with_output().unwrap();
    if common::stdout(&out).contains("shared step outputs could not be locked") {
        assert_eq!(common::code(&out), 3);
        assert_serial_prepare_outcome(start("second").wait_with_output().unwrap());
    } else {
        assert_serial_prepare_outcome(out);
    }
    assert!(root.join("second.wrote").exists());
}

fn assert_serial_prepare_outcome(out: std::process::Output) {
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(common::code(&out), 0, "{doc}");
    let diagnostics = doc["diagnostics"].to_string();
    assert!(
        diagnostics.contains("outside the generation") && diagnostics.contains("shared/value"),
        "{doc}"
    );
}

#[test]
fn a_parts_parents_external_declaration_keeps_both_routes_serial() {
    let sample = common::Sample::new();
    std::fs::create_dir(sample.dir.path().join("outside")).unwrap();
    for prepare in [
        "",
        r#"prepare-output = { root = "studio", bytes = 4194304 }"#,
    ] {
        let source = format!(
            r#"
[external.shared]
root = "outside"
targets = ["bundle"]

[target.bundle]
runner = "parts"
parts = ["reader"]
{prepare}

[step.prepare]
command = ["true"]

[target.reader]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
command = ["true"]
"#
        );
        std::fs::write(sample.dir.path().join("fast-gate.toml"), source).unwrap();
        let (doc, out) = sample.json(&["run", "bundle"]);
        assert_eq!(common::code(&out), 0, "{doc}");
        assert!(
            doc["diagnostics"]
                .to_string()
                .contains("shared external resources"),
            "{doc}"
        );
    }
}

#[test]
fn a_prepare_refuses_a_private_inode_under_an_ordinary_output_name() {
    if common::guard_off() {
        return;
    }
    let mut sample = common::Sample::new();
    sample.dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    common::git(sample.dir.path(), &["init", "-q", "-b", "main"]);
    let root = sample.dir.path();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    std::fs::create_dir(root.join("fixture-private")).unwrap();
    std::fs::write(
        root.join("fixture-private/value"),
        "harmless private fixture",
    )
    .unwrap();
    std::fs::write(
        root.join("fast-gate.toml"),
        r#"
[target.bundle]
runner = "parts"
parts = ["reader"]
prepare-output = { root = "studio", bytes = 4194304, producer-private = ["fixture-private"] }

[step.prepare]
command = ["sh", "-ec", '''
mkdir -p "$FASTGATE_RUN_DIR/studio"
if test -f move-old; then
    mv fixture-private/value "$FASTGATE_RUN_DIR/studio/generated"
elif test -f link-old; then
    ln fixture-private/value "$FASTGATE_RUN_DIR/studio/generated"
else
    printf fresh > "$FASTGATE_RUN_DIR/studio/generated"
fi
''']

[target.reader]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
command = ["touch", "read"]
"#,
    )
    .unwrap();
    let (proof, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    for (marker, reason) in [
        ("link-old", "exactly one link"),
        ("move-old", "predates the producer"),
    ] {
        std::fs::write(root.join(marker), []).unwrap();
        let (doc, code) = stage_under_flock(&sample, disk.path());
        assert_eq!(code, 3, "{doc}");
        let diagnostics = doc["diagnostics"].to_string();
        assert!(
            diagnostics.contains("studio/generated") && diagnostics.contains(reason),
            "{marker}: {doc}\n{}",
            doc["run_dir"]
                .as_str()
                .map(Path::new)
                .filter(|dir| dir.starts_with(sample.home.path()))
                .and_then(|dir| std::fs::read_to_string(dir.join("step.prepare.log")).ok())
                .unwrap_or_default()
        );
        assert!(!root.join("read").exists(), "{doc}");
    }
}

/// Like a caller holding a lock while launching the CLI, with the lock FD inherited.
fn stage_under_flock(sample: &common::Sample, queue: &Path) -> (serde_json::Value, i32) {
    let cli = sample.command();
    let mut command = Command::new("/usr/bin/flock");
    command
        .env_clear()
        .envs(
            cli.get_envs()
                .filter_map(|(name, value)| Some((name, value?))),
        )
        .current_dir(sample.dir.path())
        .arg(sample.home.path().join("held-prepare.lock"))
        .arg(cli.get_program());
    run_stage(&mut command, queue, &["run", "bundle"], false)
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_filtered_prepare_cannot_fund_a_larger_full_prepare() {
    let mut sample = common::Sample::new();
    sample.dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    common::git(sample.dir.path(), &["init", "-q", "-b", "main"]);
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    std::fs::write(sample.dir.path().join("fast-gate.toml"), r#"
[target.bundle]
runner = "parts"
parts = ["small", "large"]
prepare-output = { root = "studio", bytes = 16777216 }

[step.small]
command = ["sh", "-ec", 'mkdir -p "$FASTGATE_RUN_DIR/studio"; printf x > "$FASTGATE_RUN_DIR/studio/small"']

[step.large]
command = ["sh", "-ec", '''
mkdir -p "$FASTGATE_RUN_DIR/studio"
count=2
if test -f grow; then count=4; fi
dd if=/dev/zero of="$FASTGATE_RUN_DIR/studio/large" bs=1M count="$count" status=none
''']

[target.small]
runner = "command"
selection = "opt-in"
needs = ["small"]
command = ["sh", "-ec", 'test -f "$FASTGATE_RUN_DIR/studio/small"']

[target.large]
runner = "command"
selection = "opt-in"
needs = ["large"]
command = ["sh", "-ec", '''
bytes=2097152
if test -f grow; then bytes=4194304; fi
test "$(wc -c < "$FASTGATE_RUN_DIR/studio/large")" = "$bytes"
''']
"#).unwrap();
    for (args, cases) in [
        (&["run", "bundle", "--case", "small::small"][..], 1),
        (&["run", "bundle", "--case", "large::large"][..], 1),
        (&["run", "bundle"][..], 2),
    ] {
        let mut audit = vec!["audit", "bundle", "--prepare"];
        audit.extend_from_slice(&args[2..]);
        let (proof, code) = stage_command(&sample, disk.path(), &audit, false);
        assert_eq!(code, 0, "{proof}");
        let (doc, code) = stage_command(&sample, disk.path(), args, false);
        assert_eq!(code, 0, "{doc}");
        assert_eq!(doc["cases"]["passed"], cases, "{doc}");
    }
    std::fs::write(sample.dir.path().join("grow"), []).unwrap();
    let (stopped, code) = stage_command(&sample, disk.path(), &["run", "bundle"], false);
    assert_eq!(code, 3, "{stopped}");
    assert!(
        stopped["diagnostics"].to_string().contains("funded limit"),
        "{stopped}"
    );
    let (retried, code) = stage_command(&sample, disk.path(), &["run", "bundle"], false);
    assert_eq!(code, 0, "{retried}");
    assert_eq!(retried["cases"]["passed"], 2, "{retried}");
}

#[test]
#[ignore = "requires guarded strace, unprivileged FUSE and local queue disk"]
fn the_cli_shares_one_prepare_across_top_level_targets() {
    let parent = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let mut sample = common::Sample::new();
    sample.dir = parent;
    let root = sample.dir.path();
    common::git(root, &["init", "-q", "-b", "main"]);
    std::fs::write(
        root.join("fast-gate.toml"),
        r#"
[share]
cpu = "3"

[step.shared]
command = ["sh", "-ec", '''
printf 'shared\n' >> private/calls
mkdir -p "$FASTGATE_RUN_DIR/studio"
printf ready > "$FASTGATE_RUN_DIR/studio/shared"
''']

[step.extra]
command = ["sh", "-ec", 'test -f "$FASTGATE_RUN_DIR/studio/shared"; touch "$FASTGATE_RUN_DIR/studio/extra"']

[target.first]
runner = "command"
needs = ["shared"]
prepare-output = { root = "studio", bytes = 4194304, producer-private = ["private"] }
command = ["sh", "-ec", 'test -n "$FASTGATE_OUTPUT_GENERATION"; test "$(cat "$FASTGATE_RUN_DIR/studio/shared")" = ready']

[target.second]
runner = "command"
needs = ["shared", "extra"]
prepare-output = { root = "studio", bytes = 4194304, producer-private = ["private"] }
command = ["sh", "-ec", 'test -n "$FASTGATE_OUTPUT_GENERATION"; test -e "$FASTGATE_RUN_DIR/studio/extra"']
"#,
    )
    .unwrap();
    let (proof, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "first", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    let (serial, code) = stage_command(&sample, disk.path(), &["run", "first", "second"], false);
    assert_eq!(code, 1, "{serial}");
    assert!(
        serial["diagnostics"]
            .to_string()
            .contains("audit first second --prepare"),
        "{serial}"
    );
    let (proof, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "first", "second", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    std::fs::remove_file(root.join("private/calls")).unwrap();
    let (doc, code) = stage_command(&sample, disk.path(), &["run", "first", "second"], false);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert_eq!(doc["steps"].as_array().unwrap().len(), 2, "{doc}");
    assert_eq!(doc["steps"][0]["name"], "shared", "{doc}");
    assert_eq!(doc["steps"][1]["name"], "extra", "{doc}");
    assert_eq!(
        std::fs::read_to_string(root.join("private/calls")).unwrap(),
        "shared\n"
    );
    assert!(output_backing_empty(disk.path()));
}

#[test]
#[ignore = "requires guarded strace, unprivileged FUSE and local queue disk"]
fn failed_prepare_reports_every_blocked_part_with_its_dependency() {
    let (sample, disk) = coverage_fixture(
        r#"
[step.prepare]
command = ["sh", "-ec", 'test ! -e refuse-prepare; mkdir -p "$FASTGATE_RUN_DIR/studio"; touch "$FASTGATE_RUN_DIR/studio/witness"']

[target.bundle]
runner = "parts"
parts = ["first", "second"]
needs = ["prepare"]
prepare-output = { root = "studio", bytes = 4194304 }

[target.first]
runner = "command"
selection = "opt-in"
command = ["false"]

[target.second]
runner = "command"
selection = "opt-in"
command = ["false"]
"#,
    );
    coverage_audit(&sample, disk.path(), "bundle");
    std::fs::write(sample.dir.path().join("refuse-prepare"), []).unwrap();
    let (doc, code) = stage_command(&sample, disk.path(), &["run", "peer", "bundle"], false);
    assert_eq!(code, 3, "{doc}");
    let row = &doc["targets"][1];
    assert_eq!(row["name"], "bundle", "{doc}");
    assert_eq!(row["state"], "blocked", "{doc}");
    assert!(row["cases"].is_null(), "{doc}");
    for (part, name) in row["parts"]
        .as_array()
        .unwrap()
        .iter()
        .zip(["first", "second"])
    {
        assert_eq!(part["name"], name, "{doc}");
        assert_eq!(part["state"], "blocked", "{doc}");
        assert_eq!(part["blocked_by"], "prepare", "{doc}");
        assert!(part["cases"].is_null(), "{doc}");
    }
    assert_eq!(row["parts"].as_array().unwrap().len(), 2, "{doc}");
}

#[test]
#[ignore = "requires guarded strace, unprivileged FUSE and local queue disk"]
fn a_dependent_expired_before_publication_keeps_the_completed_peer_receipt() {
    let (sample, disk) = coverage_fixture(
        r#"
[step.prepare]
timeout = "12s"
command = ["sh", "-ec", '''
if test -e slow-prepare; then sleep 3; fi
mkdir -p "$FASTGATE_RUN_DIR/studio"
touch "$FASTGATE_RUN_DIR/studio/witness"
''']

[target.dependent]
runner = "command"
needs = ["prepare"]
prepare-output = { root = "studio", bytes = 4194304 }
timeout = "2s"
command = ["touch", "dependent-ran"]
"#,
    );
    coverage_audit(&sample, disk.path(), "dependent");
    std::fs::write(sample.dir.path().join("slow-prepare"), []).unwrap();
    let (doc, code) = stage_command(&sample, disk.path(), &["run", "peer", "dependent"], false);
    assert_eq!(code, 3, "{doc}");
    assert_eq!(doc["steps"][0]["passed"], true, "{doc}");
    assert_eq!(doc["targets"][0]["name"], "peer", "{doc}");
    assert_eq!(doc["targets"][0]["status"], "passed", "{doc}");
    assert_eq!(doc["targets"][1]["name"], "dependent", "{doc}");
    assert_eq!(doc["targets"][1]["state"], "expired_before_exec", "{doc}");
    assert!(doc["targets"][1]["cases"].is_null());
    assert_eq!(doc["cases"]["passed"], 1, "{doc}");
    assert_eq!(
        doc["publication"],
        serde_json::json!({"status": "incomplete", "target": "dependent", "part": null}),
        "{doc}"
    );
    assert!(!sample.dir.path().join("dependent-ran").exists());
    assert!(output_backing_empty(disk.path()));
}

fn coverage_fixture(config: &str) -> (common::Sample, tempfile::TempDir) {
    let mut sample = common::Sample::new();
    sample.dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let root = sample.dir.path();
    common::git(root, &["init", "-q", "-b", "main"]);
    std::fs::write(
        root.join("fast-gate.toml"),
        format!(
            "[share]\ncpu = '3'\n[target.peer]\nrunner = 'command'\ncommand = ['true']\n{config}"
        ),
    )
    .unwrap();
    (sample, disk)
}

fn coverage_audit(sample: &common::Sample, disk: &Path, target: &str) {
    let (proof, code) = stage_command(sample, disk, &["audit", "peer", target, "--prepare"], false);
    assert_eq!(code, 0, "{proof}");
}

#[test]
#[ignore = "requires guarded strace and local queue disk"]
fn a_prepare_audit_tracks_a_bash_subshells_working_directory() {
    let (sample, disk) = coverage_fixture(
        r#"
[step.prepare]
command = ["/bin/bash", "-ec", '''
before="$PWD"
subshell=$(cd "$FASTGATE_RUN_DIR/studio" && pwd)
test "$PWD" = "$before"
test "$subshell" = "$FASTGATE_RUN_DIR/studio"
(cd "$subshell" && printf witness > generated)
''']

[target.dependent]
runner = "command"
needs = ["prepare"]
prepare-output = { root = "studio", bytes = 4194304 }
command = ["true"]
"#,
    );
    coverage_audit(&sample, disk.path(), "dependent");
}
