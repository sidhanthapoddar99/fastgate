//! Graph eligibility against real queue admission and supervised job retirement.

mod rust_reader;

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
        let ledger = Store::at(&runtime.path().join("queue"))
            .unwrap()
            .activate_jobs()
            .unwrap();
        let mut queue = Queue::new(ledger.store().unwrap(), limits);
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
    let ledger = Store::at(&runtime.join("fastgate/queue"))
        .unwrap()
        .activate_jobs()
        .unwrap()
        .activate_outputs()
        .unwrap();
    let mut limits = Limits::from_config(&Default::default()).unwrap();
    limits.reserve_cpu = Amount::Count(0);
    limits.reserve_memory = Some(Amount::Count(0));
    limits.disk_floor = Amount::Count(0);
    limits.memory_floor = Amount::Count(0);
    limits.edit_lane = 0;
    let mut queue = Queue::new(ledger.store().unwrap(), limits);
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
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn the_cli_publishes_before_two_readers_and_can_retire_the_output() {
    let sample = common::Sample::on_disk();
    let queue_disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let source = r#"
[share]
cpu = "4"

[target.bundle]
runner = "parts"
parts = ["reader-a", "reader-b"]
prepare-output = { root = "studio", bytes = 4194304 }

[step.prepare]
timeout = "15s"
command = ["sh", "-ec", '''
mkdir -p "$FASTGATE_RUN_DIR/studio"
printf expected > "$FASTGATE_RUN_DIR/studio/witness"
dd if=/dev/zero of="$FASTGATE_RUN_DIR/studio/payload" bs=1024 count=512 status=none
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
    std::fs::write(root.join("fastgate.toml"), source).unwrap();
    let (proof, code) = stage_command(
        &sample,
        queue_disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    // The second publication uses history. The combined disk allocation is less
    // than three copies of the payload, so it cannot also fund the provider.
    for _ in 0..2 {
        let (doc, code) = stage_command(&sample, queue_disk.path(), &["run", "bundle"], false);
        assert_eq!(code, 0, "{doc}\n{}", reader_logs(&doc));
        assert_eq!(doc["cases"]["passed"], 2, "{doc}");
        assert_eq!(doc["steps"][0]["name"], "prepare", "{doc}");
        assert_eq!(doc["steps"][0]["passed"], true, "{doc}");
        assert!(output_backing_empty(queue_disk.path()));
    }
    std::fs::write(root.join("exceed-scratch"), []).unwrap();
    // A reader can exceed its earlier scratch peak and finish within its cold cap.
    let (doc, code) = stage_command(&sample, queue_disk.path(), &["run", "bundle"], false);
    assert_eq!(code, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
}

#[test]
#[ignore = "requires Linux Landlock, a guarded strace and local queue disk"]
fn verified_shared_prepare_uses_serial_parts_under_an_eight_gib_cap() {
    let sample = common::Sample::on_disk();
    let backing = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let config = r#"
[target.bundle]
runner = "parts"
parts = ["first", "second"]
prepare-output = { root = "studio", bytes = 4194304 }

[step.prepare]
command = ["sh", "-ec", '''
mkdir -p "$FASTGATE_RUN_DIR/studio"
printf ready > "$FASTGATE_RUN_DIR/studio/mark"
''']

[target.first]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
command = ["sh", "-ec", '''
test "$(cat "$FASTGATE_RUN_DIR/studio/mark")" = ready
test -z "${FASTGATE_OUTPUT_GENERATION:-}"
printf first > "$FASTGATE_RUN_DIR/studio/order"
''']

[target.second]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
command = ["sh", "-ec", '''
test "$(cat "$FASTGATE_RUN_DIR/studio/order")" = first
test -z "${FASTGATE_OUTPUT_GENERATION:-}"
''']
"#;
    std::fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();
    let (audited, exit) = run_stage(
        sample.command().env("FG_TEST_COLD_MEMORY_MIB", "512"),
        backing.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(exit, 0, "{audited}");

    let command = sample.command();
    let mut capped = Command::new("systemd-run");
    capped
        .args([
            "--user",
            "--scope",
            "--quiet",
            "--collect",
            "--expand-environment=no",
        ])
        .args(["-p", "MemoryMax=8G", "-p", "MemorySwapMax=0", "--"])
        .arg(command.get_program())
        .env_clear()
        .envs(
            command
                .get_envs()
                .filter_map(|(key, value)| Some((key, value?))),
        )
        .env("FG_TEST_COLD_MEMORY_MIB", "4096")
        .current_dir(sample.dir.path());
    let (doc, exit) = run_stage(&mut capped, backing.path(), &["run", "bundle"], false);
    assert_eq!(exit, 0, "{doc}");
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    assert_eq!(doc["steps"].as_array().unwrap().len(), 1, "{doc}");
    let diagnostics = doc["diagnostics"].to_string();
    for text in [
        "per-part route",
        "4.0 GiB for the producer",
        "4.0 GiB for the reader",
        "4.0 MiB for the provider",
    ] {
        assert!(diagnostics.contains(text), "{doc}");
    }
    assert!(output_backing_empty(backing.path()));
}

fn output_backing_empty(queue_disk: &Path) -> bool {
    let active = queue_disk.join("fastgate/queue");
    std::fs::read_dir(active).unwrap().flatten().all(|entry| {
        std::fs::read_dir(entry.path().join(".fastgate-outputs"))
            .map_or(true, |mut entries| entries.next().is_none())
    })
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
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap_or_else(|why| {
        panic!(
            "{why}: {shown}, stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        )
    });
    if !out.status.success() {
        for note in doc["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|diag| diag["notes"].as_array().into_iter().flatten())
            .filter_map(|note| {
                note.as_str()
                    .and_then(|note| note.strip_prefix("See the step log at "))
            })
        {
            if let Ok(log) = std::fs::read_to_string(note) {
                eprintln!("{note}:\n{log}");
            }
        }
    }
    (doc, common::code(&out))
}

#[test]
#[ignore = "requires Linux Landlock, a guarded strace and local queue disk"]
fn a_prepare_reports_the_exact_exit_and_signal() {
    let sample = common::Sample::new();
    let checkout = sample.dir.path();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let outside = checkout.join("outside");
    std::fs::write(&outside, "old").unwrap();
    std::fs::create_dir(checkout.join("permitted")).unwrap();
    std::fs::write(checkout.join("permitted.lock"), []).unwrap();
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
    /usr/bin/chmod 600 outside || true
    exit 9
fi
''']

[target.reader]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
command = ["sh", "-ec", "test -f \"$FASTGATE_RUN_DIR/studio/marker\""]
"#;
    let file = checkout.join("fastgate.toml");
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
    assert_retained_write_trace(&denied);
    let (clean, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{clean}");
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
    assert!(
        !prepare_step_log(&signaled)
            .with_file_name("prepare-output-view.sock")
            .exists()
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
        b"prepare writes verified v3\n".as_slice(),
    ] {
        std::fs::write(proof, obsolete).unwrap();
        let (stale, code) = stage_command(sample, disk, &["run", "bundle"], false);
        assert_eq!(code, 0, "{stale}\n{}", step_log_contents(&stale));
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
            path.extension().is_none()
                && path
                    .file_name()
                    .unwrap()
                    .as_encoded_bytes()
                    .starts_with(b"prepare-writes-")
        })
        .collect()
}

#[test]
#[ignore = "requires bubblewrap, a systemd guard and local queue disk"]
fn a_refused_prepare_reaudit_revokes_the_exact_certificate() {
    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    single_prepare(&sample, "if test -e refuse-prepare; then exit 9; fi");
    let audit = &["audit", "bundle", "--prepare"];
    let (clean, code) = stage_command(&sample, disk.path(), audit, false);
    assert_eq!(code, 0, "{clean}");
    assert_obsolete_prepare_proofs(&sample, disk.path());
    let marker = sample.dir.path().join("refuse-prepare");
    std::fs::write(&marker, []).unwrap();
    let (refused, code) = stage_command(&sample, disk.path(), audit, false);
    assert_eq!(code, 3, "{refused}");
    assert!(prepare_proofs(&sample).is_empty());
    std::fs::remove_file(marker).unwrap();
    let (serial, code) = stage_command(&sample, disk.path(), &["run", "bundle"], false);
    assert_eq!(code, 0, "{serial}");
    assert!(
        serial["diagnostics"].to_string().contains("--prepare"),
        "{serial}"
    );
}

#[test]
#[ignore = "requires Linux Landlock, guarded strace, Python 3 and local queue disk"]
fn a_prepare_audit_tracks_fchdir_and_unix_socket_pair_annotations() {
    let sample = common::Sample::new();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    std::fs::write(
        sample.dir.path().join("fastgate.toml"),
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
    let (traced, code) = stage_command(&sample, disk.path(), &args, true);
    assert_eq!(code, 0, "{traced}");
    let step_log = Path::new(traced["log"].as_str().unwrap()).join("step.prepare.log");
    let events = std::fs::read_to_string(step_log.with_extension("strace")).unwrap();
    assert!(
        events
            .lines()
            .any(|line| line.contains(" fchdir(") && line.contains("= 0"))
    );
    assert!(
        events
            .lines()
            .any(|line| line.contains(" socketpair(AF_UNIX"))
    );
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
mkdir -p "$FASTGATE_RUN_DIR/studio"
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
    std::fs::write(sample.dir.path().join("fastgate.toml"), config).unwrap();
}

#[test]
#[ignore = "requires Linux Landlock, a guarded strace and local queue disk"]
fn prepare_audit_removes_the_same_inherited_session_state_as_run() {
    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    single_prepare(
        &sample,
        r#"
test -z "${HC_TERMINAL_ID+x}" || { echo inherited-terminal; exit 1; }
test -z "${INVOCATION_ID+x}" || { echo inherited-or-generated-invocation; exit 1; }
"#,
    );
    let mut command = sample.command();
    command
        .env("HC_TERMINAL_ID", "fixture-terminal")
        .env("INVOCATION_ID", "fixture-invocation");
    let (proof, exit) = run_stage(
        &mut command,
        disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(exit, 0, "{proof}");
}

#[test]
#[ignore = "requires Linux Landlock, guarded strace, Python 3 and local queue disk"]
fn an_outside_write_through_a_cwd_alias_is_denied_by_the_mount() {
    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let outside = sample.dir.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("victim"), "untouched").unwrap();
    single_prepare(
        &sample,
        r#"
/usr/bin/python3 -I -B - <<'PYTHON'
import errno
import os

outside = os.path.abspath("outside")
stage = os.environ["FASTGATE_RUN_DIR"] + "/studio"
os.chdir(stage)
os.symlink(outside, "alias")
os.chdir("alias")
try:
    os.truncate("victim", 0)
except OSError as error:
    assert error.errno == errno.EROFS, error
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
    assert_eq!(code, 0, "{report}");
    assert_eq!(
        std::fs::read_to_string(outside.join("victim")).unwrap(),
        "untouched"
    );
    assert_eq!(prepare_proofs(&sample).len(), 1);
}

#[test]
#[ignore = "requires Linux Landlock, guarded strace, Python 3 and local queue disk"]
fn a_prepare_audit_can_keep_an_incomplete_diagnostic_trace() {
    let sample = common::Sample::on_disk();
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
    let (report, code) = stage_command(&sample, disk.path(), &args, true);
    assert_eq!(code, 0, "{report}");
    let log = Path::new(report["log"].as_str().unwrap()).join("step.prepare.log");
    let events = std::fs::read_to_string(log.with_extension("strace")).unwrap();
    assert!(events.contains("CLONE_FILES"));
    assert!(events.contains("fchmod("));
    let (private, code) = stage_command(&sample, disk.path(), &args, false);
    assert_eq!(code, 0, "{private}");
    assert_eq!(prepare_proofs(&sample).len(), 1);
}

#[test]
#[ignore = "requires bubblewrap, a systemd guard, Python 3 and local queue disk"]
fn a_prepare_audit_enforces_the_same_namespace_on_serial_and_shared_routes() {
    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let outside = sample.dir.path().join("outside");
    std::fs::write(&outside, "unchanged").unwrap();
    single_prepare(
        &sample,
        r#"
/usr/bin/python3 -I -B - <<'PYTHON'
import errno
import os

for effect in (
    lambda: os.chmod("outside", 0o644),
    lambda: os.chown("outside", os.getuid(), os.getgid()),
    lambda: os.utime("outside", (1, 1)),
    lambda: os.setxattr("outside", b"user.fastgate", b"test"),
    lambda: os.truncate("outside", 0),
):
    try:
        effect()
    except OSError as error:
        assert error.errno == errno.EROFS, error
    else:
        raise AssertionError("the readonly mount permitted a write")
PYTHON
"#,
    );
    for args in [
        &["run", "bundle"][..],
        &["audit", "bundle", "--prepare"][..],
        &["run", "bundle"][..],
    ] {
        let (report, code) = stage_command(&sample, disk.path(), args, false);
        if code != 0 {
            let log = report["steps"][0]["log"]
                .as_str()
                .map_or_else(|| prepare_step_log(&report), PathBuf::from);
            panic!("{report}\n{}", std::fs::read_to_string(log).unwrap());
        }
        let log = if args[0] == "audit" {
            Path::new(report["log"].as_str().unwrap()).join("step.prepare.log")
        } else {
            PathBuf::from(report["steps"][0]["log"].as_str().unwrap())
        };
        let receipt = std::fs::read_to_string(&log).unwrap();
        println!("{} {receipt}", args[0]);
        assert!(
            receipt.contains("fastgate prepare namespace setup:"),
            "{receipt}"
        );
        if args[0] == "audit" {
            assert!(receipt.contains("read-only write denials"), "{receipt}");
            assert!(log.with_extension("strace").is_file());
        }
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "unchanged");
    }
}

#[test]
#[ignore = "requires bubblewrap, a systemd guard and Python 3"]
fn a_prepare_cache_is_warm_at_its_recipe_path_without_adopting_host_files() {
    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let root = sample.dir.path();
    std::fs::write(root.join("outside"), "outside").unwrap();
    single_prepare(
        &sample,
        r#"
/usr/bin/python3 -I -B - <<'PYTHON'
import errno
import os
from pathlib import Path

assert not Path("builder/host").exists()
dst = os.open("builder", os.O_RDONLY | os.O_DIRECTORY)
try:
    os.link("outside", "alias", dst_dir_fd=dst)
except OSError as error:
    assert error.errno == errno.EXDEV, error
else:
    raise AssertionError("an inode crossed the cache mount")
finally:
    os.close(dst)

counter = Path("builder/counter")
count = int(counter.read_text()) + 1 if counter.exists() else 1
lock = Path("builder.lock")
assert lock.read_text() == ("ours" if count > 1 else "")
lock.write_text("ours")
counter.write_text(str(count))
print(f"prepare-cache-count={count}")
PYTHON
"#,
    );
    let config_path = root.join("fastgate.toml");
    let config = std::fs::read_to_string(&config_path).unwrap().replace(
        "bytes = 4194304",
        r#"bytes = 4194304, producer-private = ["builder"], producer-private-files = ["builder.lock"]"#,
    );
    std::fs::write(config_path, config).unwrap();
    for count in 1..=2 {
        let (report, code) = stage_command(&sample, disk.path(), &["run", "bundle"], false);
        let log = std::fs::read_to_string(report["steps"][0]["log"].as_str().unwrap()).unwrap();
        assert_eq!(code, 0, "{report}\n{log}");
        assert!(
            log.contains(&format!("prepare-cache-count={count}")),
            "{log}"
        );
        if count == 1 {
            assert!(!root.join("builder").exists());
            assert!(!root.join("builder.lock").exists());
            std::fs::create_dir(root.join("builder")).unwrap();
            std::fs::write(root.join("builder/host"), "ctl-owned").unwrap();
            std::fs::write(root.join("builder.lock"), "ctl-lock").unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(root.join("builder/host")).unwrap(),
            "ctl-owned"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("builder.lock")).unwrap(),
            "ctl-lock"
        );
        assert!(!root.join("builder/counter").exists());
        assert!(!root.join("builder/alias").exists());
    }
}

#[test]
#[ignore = "requires bubblewrap and a systemd guard"]
fn a_prepare_cache_waiter_runs_after_the_interrupted_writer_retires() {
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    use std::process::Stdio;

    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let config = sample.dir.path().join("fastgate.toml");
    single_prepare(
        &sample,
        r#"
if test "${HOLD_CACHE:-}" = yes; then
    printf 'old writer
' > builder/retained
    echo cache-writer-ready
    exec sleep 40
fi
if test "${HOLD_CACHE:-}" = no; then
    test "$(cat builder/retained)" = "old writer"
    echo cache-waiter-entered
fi
"#,
    );
    let source = std::fs::read_to_string(&config).unwrap().replace(
        "bytes = 4194304",
        r#"bytes = 4194304, producer-private = ["builder"]"#,
    );
    std::fs::write(config, format!("[share]\ncpu = '4'\n{source}")).unwrap();
    let (proof, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    let start = |hold| {
        sample
            .command()
            .args(["run", "bundle", "--json"])
            .env("FASTGATE_PRIVATE_QUEUE", disk.path())
            .env("PATH", "/usr/bin:/bin")
            .env("HOLD_CACHE", hold)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let runs = sample.home.path().join("fastgate/runs");
    let mut writer = start("yes");
    let pin = pidfd_open(Pid::from_child(&writer), PidfdFlags::empty()).unwrap();
    let ready = await_prepare_log(&mut writer, &runs, "prepare", "cache-writer-ready");
    if ready.is_none() {
        let _ = pidfd_send_signal(&pin, Signal::INT);
        let out = writer.wait_with_output().unwrap();
        panic!(
            "the writer did not acquire the cache: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }
    let waiter = start("no");
    let store = common::interrupt::active_store(&disk.path().join("fastgate/queue"));
    let lock = fastgate_run::session::prepare_cache_key(sample.dir.path()).unwrap();
    let cutoff = Instant::now() + Duration::from_secs(5);
    let mut queued = false;
    while Instant::now() < cutoff {
        if store.scan().unwrap().tickets.iter().any(|ticket| {
            ticket.ask.locks.get(&lock) == Some(&fastgate_queue::model::LockMode::Exclusive)
        }) {
            queued = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(prepare_log_at_barrier(&runs, "prepare", "cache-waiter-entered").is_none());
    pidfd_send_signal(&pin, Signal::INT).unwrap();
    let interrupted = writer.wait_with_output().unwrap();
    let completed = waiter.wait_with_output().unwrap();
    let report: serde_json::Value = serde_json::from_slice(&completed.stdout).unwrap();
    assert!(queued, "{report}");
    assert_eq!(common::code(&interrupted), 130, "{:?}", interrupted.stdout);
    assert_eq!(common::code(&completed), 0, "{report}");
    assert!(prepare_log_at_barrier(&runs, "prepare", "cache-waiter-entered").is_some());
    assert!(!sample.dir.path().join("builder").exists());
}

#[test]
#[ignore = "requires bubblewrap, unprivileged FUSE and a systemd guard"]
fn a_propagated_mount_discards_the_shared_prepare_and_runs_local_prepares() {
    use std::os::unix::fs::PermissionsExt;

    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let visible = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir_in(disk.path())
        .unwrap();
    single_prepare(
        &sample,
        r#"
if test -n "${FASTGATE_OUTPUT_GENERATION:-}" && test "${MOUNT_FIXTURE:-}" = yes; then
    echo waiting-for-host-mount
    sleep 10
    exit 19
fi
"#,
    );
    let config_path = sample.dir.path().join("fastgate.toml");
    let config = std::fs::read_to_string(&config_path).unwrap().replace(
        r#"command = ["true"]"#,
        r#"command = ["sh", "-ec", 'test -z "${FASTGATE_OUTPUT_GENERATION:-}"; test "$(cat "$FASTGATE_RUN_DIR/studio/marker")" = prepared']

[target.other]
runner = "command"
command = ["sh", "-ec", "echo ran >> unrelated-runs"]
"#,
    );
    std::fs::write(config_path, config).unwrap();
    let (audit, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "bundle", "other", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{audit}");
    let child = sample
        .command()
        .args(["run", "bundle", "other", "--json"])
        .env("FASTGATE_PRIVATE_QUEUE", disk.path())
        .env("PATH", "/usr/bin:/bin")
        .env("MOUNT_FIXTURE", "yes")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let runs = Path::new(audit["log"].as_str().unwrap()).parent().unwrap();
    wait_until(|| {
        std::fs::read_dir(runs).unwrap().flatten().any(|entry| {
            std::fs::read_to_string(entry.path().join("step.prepare.log"))
                .is_ok_and(|log| log.contains("waiting-for-host-mount"))
        })
    });
    let done = with_host_fuse(visible.path(), || child.wait_with_output().unwrap());
    let report: serde_json::Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(
        common::code(&done),
        0,
        "{report}\n{}",
        step_log_contents(&report)
    );
    assert_eq!(report["cases"]["passed"], 2, "{report}");
    assert!(
        report["diagnostics"]
            .to_string()
            .contains("the parts will prepare separately"),
        "{report}"
    );
    let observed = report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|row| row["notes"].as_array().into_iter().flatten())
        .filter_map(serde_json::Value::as_str)
        .find_map(|note| note.strip_prefix("See the step log at "))
        .expect("the fallback names the interrupted producer");
    let log = std::fs::read_to_string(Path::new(observed).with_extension("mount-changed")).unwrap();
    assert!(
        log.contains("mount appeared:")
            && log.contains(visible.path().to_str().unwrap())
            && log.contains("source=fast-gate-source-")
            && log.contains("(fastgate source view)"),
        "{log}"
    );
    assert_eq!(
        std::fs::read_to_string(sample.dir.path().join("unrelated-runs")).unwrap(),
        "ran\n"
    );
}

fn with_host_fuse<T>(parent: &Path, during_mount: impl FnOnce() -> T) -> T {
    use fastgate_queue::lanes::{
        BuildKey, LanePins, LanePool, LaneStatus, Mirror, MountIntent, Snapshot, Source,
        SourceIntent,
    };
    use std::{
        ffi::OsStr,
        fs::File,
        num::{NonZeroU16, NonZeroU64},
    };

    let fixture = fastgate_home::ProjectId::explicit("mount-watch-fixture").unwrap();
    let lane = LanePool::new(fixture, NonZeroU16::MIN)
        .choose(BuildKey([0; 32]), &[LaneStatus::Empty])
        .unwrap()
        .unwrap()
        .lane;
    let mount = MountIntent::plan(parent).unwrap();
    let mut pins =
        LanePins::open(lane, RunId::generate(), parent, mount.parent_identity()).unwrap();
    let writer = Registration {
        run: RunId::generate(),
        seq: 1,
        ledger_root: None,
    };
    let generation = pins.begin_write(writer.clone()).unwrap();
    let owner = (&generation, &writer);
    let snapshot = Snapshot::new([(
        "file".into(),
        Source::File {
            bytes: b"mount witness",
            executable: false,
        },
    )])
    .unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        owner,
        File::open(parent).unwrap(),
        OsStr::new("fixture"),
    )
    .unwrap();
    mirror.prepare(&generation, &snapshot).unwrap();
    let logical = Path::new("/fastgate-mount-watch-fixture");
    pins.expect_source(
        &generation,
        &writer,
        SourceIntent {
            manifest: snapshot.manifest().digest(),
            logical_root: logical.into(),
            policy: [0; 32],
        },
    )
    .unwrap();
    let mut source = mirror
        .publish(
            &mut pins,
            owner,
            &mount,
            logical,
            [0; 32],
            NonZeroU64::new(MIB).unwrap(),
        )
        .unwrap();
    assert_eq!(
        std::fs::read(mount.path().join("file")).unwrap(),
        b"mount witness"
    );
    let result = during_mount();
    pins.publish(&generation, &writer, []).unwrap();
    pins.begin_retirement(&generation).unwrap();
    source.retire(&mut pins).unwrap();
    mirror.evict(&mut pins, &generation).unwrap();
    pins.finish_retirement(&generation).unwrap();
    result
}

#[test]
#[ignore = "requires bubblewrap, unprivileged FUSE and a systemd guard"]
fn an_isolated_fastgate_source_mount_does_not_reach_a_prepare() {
    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    single_prepare(
        &sample,
        r#"
echo isolated-mount-witness-ready
while ! test -f release; do sleep .02; done
"#,
    );
    let child = sample
        .command()
        .args(["audit", "bundle", "--prepare", "--json"])
        .env("FASTGATE_PRIVATE_QUEUE", disk.path())
        .env("PATH", "/usr/bin:/bin")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let runs = sample.home.path().join("fastgate/runs");
    wait_until(|| {
        std::fs::read_dir(&runs)
            .into_iter()
            .flatten()
            .flatten()
            .any(|project| {
                std::fs::read_dir(project.path())
                    .into_iter()
                    .flatten()
                    .flatten()
                    .any(|run| {
                        std::fs::read_to_string(run.path().join("step.prepare.log"))
                            .is_ok_and(|log| log.contains("isolated-mount-witness-ready"))
                    })
            })
    });
    let mount_root = sample.views.path().join(format!(
        "fast-gate-views-{}",
        rustix::process::geteuid().as_raw()
    ));
    let done = with_host_fuse(&mount_root, || {
        std::fs::write(sample.dir.path().join("release"), []).unwrap();
        child.wait_with_output().unwrap()
    });
    let report: serde_json::Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(common::code(&done), 0, "{report}");
    assert_eq!(report["steps"][0]["passed"], true, "{report}");
    assert_eq!(prepare_proofs(&sample).len(), 1);
}

#[test]
#[ignore = "requires bubblewrap, guarded strace and local queue disk"]
fn a_sandboxed_prepare_can_resolve_its_verified_output_view() {
    let sample = common::Sample::new();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let helper = env!("CARGO_BIN_EXE_fastgate");
    single_prepare(
        &sample,
        &format!(
            r#"
view=$("{helper}" __output-view producer "$FASTGATE_OUTPUT_GENERATION")
test "$view" = "$FASTGATE_RUN_DIR"
wrong=$(/usr/bin/python3 -I -B -c 'import json, os; generation=json.loads(os.environ["FASTGATE_OUTPUT_GENERATION"]); generation["producer"]="wrong-producer"; print(json.dumps(generation))')
if refusal=$("{helper}" __output-view producer "$wrong" 2>&1); then exit 27; else test "$?" -eq 3; fi
printf '%s\n' "$refusal" | grep -q 'the output query was refused'
echo producer-query-ready
while ! test -f release-query; do sleep .02; done
"#
        ),
    );
    let mut child = sample
        .command()
        .args(["audit", "bundle", "--prepare", "--json"])
        .env("FASTGATE_PRIVATE_QUEUE", disk.path())
        .env("PATH", "/usr/bin:/bin")
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let runs = sample.home.path().join("fastgate/runs");
    let Some(log) = await_prepare_log(&mut child, &runs, "prepare", "producer-query-ready") else {
        std::fs::write(sample.dir.path().join("release-query"), []).unwrap();
        let out = child.wait_with_output().unwrap();
        let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let log = if report["diagnostics"][0]["notes"].is_array() {
            std::fs::read_to_string(prepare_step_log(&report)).unwrap_or_default()
        } else {
            String::from_utf8_lossy(&out.stderr).into_owned()
        };
        panic!("the producer did not reach its query barrier: {report}\n{log}");
    };
    let folder = std::fs::File::open(log.parent().unwrap()).unwrap();
    use std::os::fd::AsRawFd;
    let socket = PathBuf::from(format!(
        "/proc/self/fd/{}/prepare-output-view.sock",
        folder.as_raw_fd()
    ));
    let outside = query_from_host(&socket);
    std::fs::write(sample.dir.path().join("release-query"), []).unwrap();
    let out = child.wait_with_output().unwrap();
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(common::code(&out), 0, "{report}");
    assert_eq!(
        outside.unwrap(),
        [0],
        "a caller outside the producer cgroup was accepted"
    );
    let err = std::os::unix::net::UnixStream::connect(&socket).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
}

#[test]
#[ignore = "requires Landlock, unprivileged FUSE and a systemd guard"]
fn a_sandboxed_reader_can_only_query_its_own_generation_as_a_reader() {
    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let helper = env!("CARGO_BIN_EXE_fastgate");
    single_prepare(&sample, "");
    let config = sample.dir.path().join("fastgate.toml");
    let body = format!(
        r#"
refuse() {{
  if failure=$("{helper}" __output-view "$1" "$2" 2>&1); then exit 31; else test "$?" -eq 3; fi
  printf '%s\n' "$failure" | grep -q 'the output query was refused'
}}
verified=$("{helper}" __output-view reader "$FASTGATE_OUTPUT_GENERATION")
test "$verified" = "$FASTGATE_RUN_DIR"
refuse producer "$FASTGATE_OUTPUT_GENERATION"
if test -f other-generation; then
  other=$(cat other-generation)
  test "$other" != "$FASTGATE_OUTPUT_GENERATION"
  refuse reader "$other"
fi
printf 'reader-generation %s\n' "$FASTGATE_OUTPUT_GENERATION"
"#
    );
    let original = std::fs::read_to_string(&config).unwrap();
    let reader = serde_json::json!(["sh", "-ec", body]);
    std::fs::write(
        config,
        original.replace(r#"command = ["true"]"#, &format!("command = {reader}")),
    )
    .unwrap();
    let (audit, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{audit}");
    for _ in 0..2 {
        let (report, code) = stage_command(&sample, disk.path(), &["run", "bundle"], false);
        let log = report["targets"][0]["parts"][0]["log"]
            .as_str()
            .and_then(|path| std::fs::read_to_string(path).ok())
            .unwrap_or_default();
        assert_eq!(code, 0, "{report}\n{log}");
        assert_eq!(report["cases"]["passed"], 1, "{report}");
        let field = |prefix| {
            log.lines()
                .find_map(|line| line.strip_prefix(prefix))
                .unwrap()
        };
        let generation = field("reader-generation ");
        let log_path = Path::new(report["targets"][0]["parts"][0]["log"].as_str().unwrap());
        let dir = std::fs::File::open(log_path.parent().unwrap()).unwrap();
        use std::os::fd::AsRawFd;
        let socket = format!("/proc/self/fd/{}/reader-output-view.sock", dir.as_raw_fd());
        let denied = std::os::unix::net::UnixStream::connect(socket).unwrap_err();
        assert_eq!(denied.kind(), std::io::ErrorKind::NotFound);
        std::fs::write(sample.dir.path().join("other-generation"), generation).unwrap();
    }
}

#[test]
#[ignore = "requires bubblewrap, unprivileged FUSE and a systemd guard"]
fn sandboxed_readers_have_distinct_charged_tmp_directories() {
    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let fixed = tempfile::NamedTempFile::new_in("/tmp").unwrap();
    let host_shm = tempfile::NamedTempFile::new_in("/dev/shm").unwrap();
    let sibling = disk
        .path()
        .join("fastgate/queue/v3/.fastgate-outputs/generation-unassigned/studio/foreign");
    let views = sample
        .views
        .path()
        .join(format!("fast-gate-views-{}", rustix::process::geteuid()));
    let witness = views.join("unassigned");
    std::fs::create_dir_all(&views).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&views, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::create_dir(&witness).unwrap();
    std::fs::write(
        witness.join("foreign-generated-input"),
        "no reader may see this",
    )
    .unwrap();
    std::fs::write(fixed.path(), "host witness").unwrap();
    single_prepare(&sample, "");
    let config = sample.dir.path().join("fastgate.toml");
    let mut source = std::fs::read_to_string(&config)
        .unwrap()
        .replace("parts = [\"reader\"]", "parts = [\"reader\", \"peer\"]");
    source.truncate(source.find("[target.reader]").unwrap());
    for reader in ["reader", "peer"] {
        use std::fmt::Write;
        let script = format!(
            r#"
test "$TMPDIR" = /tmp
test ! -e '{path}'
test ! -e '{foreign}'
test ! -e '{sibling}'
test ! -e '{host_shm}'
printf '%s' '{reader}' > '{host_shm}'
printf '%s' '{reader}' > '{path}'
dd if=/dev/zero of=/tmp/charged bs=1M count=4 status=none
sleep .15
test "$(cat '{path}')" = '{reader}'
test "$(cat '{host_shm}')" = '{reader}'
printf 'private-tmp %s\n' "$(stat -c %d:%i /tmp)"
printf 'private-shm %s\n' "$(stat -c %d /dev/shm)"
"#,
            path = fixed.path().display(),
            foreign = witness.join("foreign-generated-input").display(),
            sibling = sibling.display(),
            host_shm = host_shm.path().display(),
        );
        let command = serde_json::json!(["sh", "-ec", script]);
        writeln!(
            source,
            "[target.{reader}]\nrunner = 'command'\nselection = 'opt-in'\nneeds = ['prepare']\ncommand = {command}"
        ).unwrap();
    }
    std::fs::write(config, source).unwrap();
    let (proof, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    std::fs::create_dir_all(sibling.parent().unwrap()).unwrap();
    std::fs::write(&sibling, "other generation backing").unwrap();
    let (doc, code) = stage_command(&sample, disk.path(), &["run", "bundle"], false);
    assert_eq!(code, 0, "{doc}\n{}", reader_logs(&doc));
    assert_eq!(doc["cases"]["passed"], 2, "{doc}");
    let mut identities = Vec::new();
    let mut shm_devices = Vec::new();
    for part in doc["targets"][0]["parts"].as_array().unwrap() {
        let log = std::fs::read_to_string(part["log"].as_str().unwrap()).unwrap();
        let identity = log
            .lines()
            .find_map(|line| line.strip_prefix("private-tmp "))
            .unwrap();
        identities.push(identity.to_owned());
        shm_devices.push(
            log.lines()
                .find_map(|line| line.strip_prefix("private-shm "))
                .unwrap()
                .to_owned(),
        );
    }
    assert_ne!(identities[0], identities[1]);
    // If the kernel reused a tmpfs device number after one reader finished,
    // each reader still proved it could not see the host witness.
    assert_eq!(shm_devices.len(), 2);
    assert_eq!(std::fs::metadata(host_shm.path()).unwrap().len(), 0);
    assert_eq!(
        std::fs::read_to_string(sibling).unwrap(),
        "other generation backing"
    );
    let peaks = recorded_reader_tmp_peaks(&sample);
    assert_eq!(peaks.len(), 2, "{peaks:?}");
    assert!(peaks.into_iter().all(|bytes| bytes >= 4 * MIB));
    assert_eq!(
        std::fs::read_to_string(fixed.path()).unwrap(),
        "host witness"
    );
}

#[test]
#[ignore = "requires bubblewrap, unprivileged FUSE and a systemd guard"]
fn an_unlinked_reader_tmp_file_stays_charged_to_its_job() {
    let sample = common::Sample::on_disk();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let path = sample.dir.path().join("fastgate.toml");
    let body = r#"
/usr/bin/python3 -I -B - <<'PYTHON'
from contextlib import ExitStack
import os
from pathlib import Path
import tempfile
import time

relative = Path("/proc/self/cgroup").read_text().split("0::", 1)[1].strip()
group = Path("/sys/fs/cgroup" + relative)
parents = [group, *group.parents]
def count(directory):
    return int(dict(line.split() for line in (directory / "memory.stat").read_text().splitlines())["shmem"])

# There must be a cap within this runner's tree of systemd units.
limited = next(path for path in parents if (path / "memory.max").is_file()
               and (path / "memory.max").read_text().strip().isdigit())
assert (limited / "memory.swap.max").read_text().strip() == "0", limited
size = 24 * 1024 * 1024
with ExitStack() as files:
    for path, tag in [("/tmp", "tmp"), ("/dev/shm", "shm")]:
        before = count(limited)
        before_names = set(Path(path).iterdir())
        held = files.enter_context(tempfile.TemporaryFile(dir=path))
        assert os.fstat(held.fileno()).st_nlink == 0
        os.posix_fallocate(held.fileno(), 0, size)
        assert set(Path(path).iterdir()) == before_names
        # Wait for the batched shared-memory counter while both files stay charged.
        deadline = time.monotonic() + 3
        through = count(limited)
        while through < before + size - 1024 * 1024 and time.monotonic() < deadline:
            time.sleep(0.02)
            through = count(limited)
        assert through >= before + size - 1024 * 1024, (path, before, through, size)
        print(f"unlinked-{tag}-charge={through - before}", flush=True)
    assert int((limited / "memory.current").read_text()) >= 2 * size
    assert int((limited / "memory.max").read_text()) >= 2 * size
    print(f"unlinked-tmp-group={limited}", flush=True)
    time.sleep(0.4)
PYTHON
"#;
    let reader = serde_json::json!(["sh", "-ec", body]);
    std::fs::write(path, format!(r#"
[step.prepare]
command = ["sh", "-ec", 'mkdir -p "$FASTGATE_RUN_DIR/studio"; touch "$FASTGATE_RUN_DIR/studio/witness"']
[target.reader]
runner = "command"
needs = ["prepare"]
prepare-output = {{ root = "studio", bytes = 4194304 }}
command = {reader}
"#)).unwrap();
    let (proof, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "reader", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    let (doc, code) = stage_command(&sample, disk.path(), &["run", "reader"], false);
    let log = doc["targets"][0]["log"]
        .as_str()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default();
    assert_eq!(code, 0, "{doc}\n{log}");
    assert!(log.contains("unlinked-tmp-charge="), "{log}");
    assert!(log.contains("unlinked-shm-charge="), "{log}");
    let group = log
        .lines()
        .find_map(|line| line.strip_prefix("unlinked-tmp-group="))
        .unwrap();
    assert!(
        fastgate_queue::scope::Slice::from_dir(Path::new(group)).is_some(),
        "{group}"
    );
    assert!(
        doc["tmpfs"]["shmem_peak_bytes"]
            .as_u64()
            .is_some_and(|peak| peak >= 23 * MIB),
        "{doc}"
    );
    assert!(
        doc["tmpfs"]["tmpdir_peak_bytes"]
            .as_u64()
            .is_some_and(|peak| peak < 24 * MIB),
        "{doc}"
    );
}

fn reader_logs(report: &serde_json::Value) -> String {
    report["targets"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|target| {
            std::iter::once(target).chain(target["parts"].as_array().into_iter().flatten())
        })
        .filter_map(|part| part["log"].as_str())
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect::<Vec<_>>()
        .join("\n")
}

fn recorded_reader_tmp_peaks(sample: &common::Sample) -> Vec<u64> {
    let queue = sample.home.path().join("fastgate/queue");
    std::fs::read_dir(queue)
        .unwrap()
        .flatten()
        .flat_map(|version| {
            std::fs::read_dir(version.path().join("peaks"))
                .into_iter()
                .flatten()
                .flatten()
        })
        .flat_map(|project| {
            std::fs::read_dir(project.path())
                .into_iter()
                .flatten()
                .flatten()
        })
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with("run_published-part_bundle_") && name.ends_with(".json")
        })
        .map(|entry| {
            let record: serde_json::Value =
                serde_json::from_slice(&std::fs::read(entry.path()).unwrap()).unwrap();
            record["runs"][0]["temp_peaks"]["tmpdir"].as_u64().unwrap()
        })
        .collect()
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

fn query_from_host(path: &Path) -> std::io::Result<[u8; 1]> {
    use std::io::Read;
    let mut peer = std::os::unix::net::UnixStream::connect(path)?;
    peer.set_read_timeout(Some(Duration::from_secs(3)))?;
    let mut result = [0; 1];
    peer.read_exact(&mut result)?;
    Ok(result)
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

fn step_log_contents(report: &serde_json::Value) -> String {
    report["steps"][0]["log"]
        .as_str()
        .and_then(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default()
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
            .any(|line| { line.contains("\"outside\"") && line.contains("= -1 EROFS") }),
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
    assert!(notes.contains("fastgate audit bundle --prepare"), "{doc}");
}

#[test]
fn a_declared_checkout_write_is_refused_before_the_local_prepare_starts() {
    let sample = common::Sample::new();
    let root = sample.dir.path();
    std::fs::write(root.join("checkout-output"), "original").unwrap();
    std::fs::write(
        root.join("fastgate.toml"),
        r#"
[target.bundle]
runner = "parts"
parts = ["reader"]
prepare-output = { root = "studio", bytes = 4194304 }

[step.prepare]
outputs = ["checkout-output"]
command = ["sh", "-ec", "echo replaced > checkout-output"]

[target.reader]
runner = "command"
selection = "opt-in"
needs = ["prepare"]
command = ["touch", "reader-started"]
"#,
    )
    .unwrap();
    let (report, out) = sample.json(&["run", "bundle"]);
    assert_eq!(common::code(&out), 3, "{report}");
    assert!(
        report["diagnostics"]
            .to_string()
            .contains("outside the generation"),
        "{report}"
    );
    assert!(
        report["diagnostics"]
            .to_string()
            .contains("checkout-output"),
        "{report}"
    );
    assert!(
        report["steps"].as_array().is_none_or(Vec::is_empty),
        "{report}"
    );
    assert_eq!(
        std::fs::read_to_string(root.join("checkout-output")).unwrap(),
        "original"
    );
    assert!(!root.join("reader-started").exists());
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
        std::fs::write(sample.dir.path().join("fastgate.toml"), source).unwrap();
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
        root.join("fastgate.toml"),
        r#"
[target.bundle]
runner = "parts"
parts = ["reader"]
prepare-output = { root = "studio", bytes = 4194304 }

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
    let (proof, code) = run_stage(
        sample
            .command()
            .env(common::LIGHT_JOBS.0, common::LIGHT_JOBS.1),
        disk.path(),
        &["audit", "bundle", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    for (marker, reason) in [
        ("link-old", "Invalid cross-device link"),
        ("move-old", "mv:"),
    ] {
        std::fs::write(root.join(marker), []).unwrap();
        let (doc, code) = stage_under_flock(&sample, disk.path());
        assert_eq!(code, 3, "{doc}");
        let log = std::fs::read_to_string(prepare_step_log(&doc)).unwrap();
        assert!(log.contains(reason), "{marker}: {doc}\n{log}");
        assert_eq!(
            std::fs::read_to_string(root.join("fixture-private/value")).unwrap(),
            "harmless private fixture",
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
    command.env(common::LIGHT_JOBS.0, common::LIGHT_JOBS.1);
    run_stage(&mut command, queue, &["run", "bundle"], false)
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_filtered_prepare_cannot_fund_a_larger_full_prepare() {
    let mut sample = common::Sample::on_disk();
    sample.dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    common::git(sample.dir.path(), &["init", "-q", "-b", "main"]);
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    std::fs::write(sample.dir.path().join("fastgate.toml"), r#"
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
fn the_cli_shares_only_identical_ordered_prepares() {
    let parent = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let disk = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
    let mut sample = common::Sample::new();
    sample.dir = parent;
    let root = sample.dir.path();
    common::git(root, &["init", "-q", "-b", "main"]);
    std::fs::write(
        root.join("fastgate.toml"),
        r#"
[share]
cpu = "3"

[step.first]
command = ["sh", "-ec", 'mkdir -p "$FASTGATE_RUN_DIR/studio"; printf first > "$FASTGATE_RUN_DIR/studio/value"']

[step.second]
command = ["sh", "-ec", 'mkdir -p "$FASTGATE_RUN_DIR/studio"; printf second > "$FASTGATE_RUN_DIR/studio/value"']

[target.forward]
runner = "command"
needs = ["first", "second"]
prepare-output = { root = "studio", bytes = 4194304 }
command = ["sh", "-ec", 'test -n "${FASTGATE_OUTPUT_GENERATION:-}" || test -f allow-local; test "$(cat "$FASTGATE_RUN_DIR/studio/value")" = second']

[target.same]
runner = "command"
needs = ["first", "second"]
prepare-output = { root = "studio", bytes = 4194304 }
command = ["sh", "-ec", 'test -n "${FASTGATE_OUTPUT_GENERATION:-}" || test -f allow-local; test "$(cat "$FASTGATE_RUN_DIR/studio/value")" = second']

[target.reverse]
runner = "command"
needs = ["second", "first"]
prepare-output = { root = "studio", bytes = 4194304 }
command = ["sh", "-ec", 'test -n "${FASTGATE_OUTPUT_GENERATION:-}" || test -f allow-local; test "$(cat "$FASTGATE_RUN_DIR/studio/value")" = first']
"#,
    )
    .unwrap();
    let (proof, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "forward", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    std::fs::write(root.join("allow-local"), []).unwrap();
    let (serial, code) = stage_command(&sample, disk.path(), &["run", "forward", "reverse"], false);
    assert_eq!(code, 0, "{serial}");
    assert_eq!(serial["cases"]["passed"], 2, "{serial}");
    assert!(
        serial["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|diagnostic| {
                diagnostic["severity"] == "warning"
                    && diagnostic["cause"].as_str().is_some_and(|cause| {
                        cause.contains("audit forward reverse --prepare")
                            && cause.contains("Each leaf will prepare separately")
                    })
            }),
        "{serial}"
    );
    std::fs::remove_file(root.join("allow-local")).unwrap();
    let (proof, code) = stage_command(
        &sample,
        disk.path(),
        &["audit", "forward", "same", "reverse", "--prepare"],
        false,
    );
    assert_eq!(code, 0, "{proof}");
    let (doc, code) = stage_command(
        &sample,
        disk.path(),
        &["run", "forward", "same", "reverse"],
        false,
    );
    assert_eq!(code, 0, "{doc}\n{}", reader_logs(&doc));
    assert_eq!(doc["cases"]["passed"], 3, "{doc}");
    let steps = doc["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 4, "{doc}");
    let mut logs = steps
        .iter()
        .map(|step| step["log"].as_str().unwrap())
        .collect::<Vec<_>>();
    logs.sort_unstable();
    logs.dedup();
    assert_eq!(logs.len(), 4, "{doc}");
    assert!(output_backing_empty(disk.path()));

    // Two funded reader lanes cannot coexist with the second writer at width two.
    let config = root.join("fastgate.toml");
    let narrow = std::fs::read_to_string(&config)
        .unwrap()
        .replace("cpu = \"3\"", "cpu = \"2\"");
    std::fs::write(&config, narrow).unwrap();
    std::fs::write(root.join("allow-local"), []).unwrap();
    let (local, code) = stage_command(
        &sample,
        disk.path(),
        &["run", "forward", "same", "reverse"],
        false,
    );
    assert_eq!(code, 0, "{local}");
    assert_eq!(local["cases"]["passed"], 3, "{local}");
    assert!(
        local["diagnostics"]
            .to_string()
            .contains("publication barrier"),
        "{local}"
    );
    assert!(output_backing_empty(disk.path()));
}

#[test]
fn unaudited_recipes_never_read_another_leafs_generated_bytes() {
    let sample = common::Sample::on_disk();
    let config = r#"
[step.a]
command = ["sh", "-ec", 'printf a > "$FASTGATE_RUN_DIR/value"']
[step.b]
command = ["sh", "-ec", 'printf b > "$FASTGATE_RUN_DIR/value"; touch "$FASTGATE_RUN_DIR/b-only"']

[target.both]
runner = "command"
needs = ["a", "b"]
prepare-output = { root = "studio", bytes = 4194304 }
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/value")" = b; test -f "$FASTGATE_RUN_DIR/b-only"']

[target.first]
runner = "command"
needs = ["a"]
prepare-output = { root = "studio", bytes = 4194304 }
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/value")" = a; test ! -e "$FASTGATE_RUN_DIR/b-only"']

[target.second]
runner = "command"
needs = ["b"]
prepare-output = { root = "studio", bytes = 4194304 }
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/value")" = b']

[target.third]
runner = "command"
needs = ["a"]
prepare-output = { root = "studio", bytes = 4194304 }
command = ["sh", "-ec", 'test "$(cat "$FASTGATE_RUN_DIR/value")" = a; test ! -e "$FASTGATE_RUN_DIR/b-only"']
"#;
    let file = sample.dir.path().join("fastgate.toml");
    std::fs::write(&file, config).unwrap();
    for targets in [&["both", "first"][..], &["first", "second", "third"][..]] {
        let args = std::iter::once("run")
            .chain(targets.iter().copied())
            .collect::<Vec<_>>();
        let (doc, out) = sample.json(&args);
        assert_eq!(common::code(&out), 0, "{doc}");
        assert_eq!(doc["cases"]["passed"], targets.len(), "{doc}");
        assert!(
            doc["diagnostics"]
                .to_string()
                .contains("Each leaf will prepare separately"),
            "{doc}"
        );
    }

    let legacy = config.replace(
        "prepare-output = { root = \"studio\", bytes = 4194304 }\n",
        "",
    );
    std::fs::write(file, legacy).unwrap();
    let (doc, out) = sample.json(&["run", "both", "first"]);
    assert_eq!(common::code(&out), 3, "{doc}");
    assert!(
        doc["diagnostics"]
            .to_string()
            .contains("`both` needs [a, b] and `first` needs [a]"),
        "{doc}"
    );
    assert!(doc["steps"].as_array().is_none_or(Vec::is_empty), "{doc}");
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
fn a_dependent_expired_before_publication_reports_the_peer_held_at_the_barrier() {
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
    assert_eq!(doc["targets"][0]["state"], "not_started", "{doc}");
    assert!(doc["targets"][0]["cases"].is_null(), "{doc}");
    assert_eq!(doc["targets"][1]["name"], "dependent", "{doc}");
    assert_eq!(doc["targets"][1]["state"], "expired_before_exec", "{doc}");
    assert!(doc["targets"][1]["cases"].is_null());
    assert_eq!(doc["cases"]["passed"], 0, "{doc}");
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
        root.join("fastgate.toml"),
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
