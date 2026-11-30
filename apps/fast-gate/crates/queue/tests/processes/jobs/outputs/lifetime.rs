use super::{CAP, disk_fixture, helper, serial};
use fast_gate_home::ProjectId;
use fast_gate_queue::jobs::lifecycle::{AdmittedJob, Job, Verdict};
use fast_gate_queue::jobs::output::{
    GenerationId, JobOutputs, OutputCap, OutputManifest, OutputProviderRoot, OutputRole, ReaderRoom,
};
use fast_gate_queue::lanes::{
    BuildKey, Generation, LanePins, LanePool, LaneStatus, Mirror, MountIntent, PublishedSource,
    Snapshot, Source, SourceIntent,
};
use fast_gate_queue::launch::RetiredJob;
use fast_gate_queue::machine::Machine;
use fast_gate_queue::model::{Amount, Registration};
use fast_gate_queue::store::{JobLedger, OutputWriter};
use fast_gate_queue::{
    Class, Ended, JobAdmission, Launch, Probe, Queue, QueuedJob, Request, RunId, Wait,
};
use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::num::{NonZeroU16, NonZeroU32, NonZeroU64};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

const DATA: &[u8] = b"original shared registry";
const VIEW: &str = "/fast-gate-output-fixture";
const READER_BYTES: u64 = 2 << 30;
const POOL_BYTES: u64 = 4 << 30;

struct Shared {
    queue: Queue,
    ledger: JobLedger,
    invocation: Registration,
    generation: GenerationId,
    checkout: PathBuf,
    fixture: PathBuf,
    readers: [RunId; 2],
}

impl Shared {
    fn new(checkout: &Path) -> Self {
        Self::with_deadline(checkout, Instant::now() + Duration::from_secs(40))
    }

    fn with_deadline(checkout: &Path, deadline: Instant) -> Self {
        fs::write(checkout.join("meminfo"), "MemAvailable: 33554432 kB\n").unwrap();
        let mut queue = helper::queue(checkout);
        queue.scopes = false;
        queue.limits.edit_lane = 0;
        queue.limits.memory_floor = Amount::Count(0);
        queue.probe = Probe::Fixed(Machine::fixed(8, POOL_BYTES, POOL_BYTES));
        let ledger = queue
            .store
            .activate_jobs()
            .unwrap()
            .activate_outputs()
            .unwrap();
        queue.store = ledger.store().unwrap();
        let worktree = checkout.join("checkout");
        fs::create_dir(&worktree).unwrap();
        let invocation = ledger
            .register_invocation(RunId::new("group").unwrap(), &worktree)
            .unwrap();
        let producer = RunId::new("prepare").unwrap();
        let readers = [RunId::new("first").unwrap(), RunId::new("second").unwrap()];
        for name in std::iter::once(&producer).chain(&readers) {
            ledger
                .register_job(name.clone(), invocation.clone(), "view".into(), deadline)
                .unwrap();
        }
        let generation = ledger
            .declare_output(
                &invocation,
                OutputManifest {
                    producer,
                    consumers: readers.iter().cloned().collect(),
                    logical_root: "studio".into(),
                    cap: OutputCap::Disk {
                        bytes: NonZeroU64::new(CAP).unwrap(),
                        backing: checkout.to_path_buf(),
                    },
                    reader: ReaderRoom {
                        threads: NonZeroU32::MIN,
                        memory: NonZeroU64::new(READER_BYTES).unwrap(),
                        locks: Default::default(),
                    },
                    provider_ram: 32 << 20,
                },
            )
            .unwrap();
        Self {
            queue,
            ledger,
            invocation,
            generation,
            checkout: worktree,
            fixture: checkout.into(),
            readers,
        }
    }

    fn request(&self, run: &RunId, bytes: u64) -> Request {
        let mut request = helper::request(run.as_str(), "p", Class::Suite, 1);
        request.worktree.clone_from(&self.checkout);
        request.ask.memory = bytes;
        request
    }

    fn submit(&self, name: &RunId, bytes: u64, uses: JobOutputs<'_>) -> QueuedJob {
        let ready = self.ledger.ready_job(name, &self.invocation).unwrap();
        self.queue
            .submit_job_with_outputs(self.request(name, bytes), &ready, uses)
            .unwrap()
    }

    fn reader(&self, index: usize) -> QueuedJob {
        self.submit(
            &self.readers[index],
            READER_BYTES,
            JobOutputs {
                produces: None,
                reads: std::slice::from_ref(&self.generation),
            },
        )
    }

    fn competitor(&self) -> fast_gate_diag::Result<fast_gate_queue::Lease> {
        self.queue
            .admit(self.competing_request(), Wait::No, &mut |_| {})
    }

    fn competing_request(&self) -> Request {
        let mut req = self.request(&RunId::new("landing").unwrap(), POOL_BYTES);
        req.priority = fast_gate_queue::Priority::Landing;
        req
    }
}

fn grant(ticket: QueuedJob) -> AdmittedJob {
    let JobAdmission::Granted(grant) = ticket.poll().unwrap() else {
        panic!("the exact job should receive its funded room");
    };
    grant
}

struct Publication {
    pins: LanePins,
    generation: Generation,
    source: PublishedSource,
    mirror: Mirror,
}

fn produce(fixture: &Shared) -> (RetiredJob, OutputWriter, Registration) {
    let mut producer = grant(fixture.submit(
        fixture.generation.producer(),
        1 << 30,
        JobOutputs {
            produces: Some(&fixture.generation),
            reads: &[],
        },
    ));
    let reg = producer.grant().registration;
    let writer = producer.fund_output(&fixture.generation).unwrap();
    let stage = writer.path().to_path_buf();
    let Launch::Started(started) = producer
        .launch(
            "view",
            &[
                "sh".into(),
                "-ec".into(),
                "mkdir studio; printf '%s' 'original shared registry' > studio/witness".into(),
            ],
            |cmd| {
                cmd.current_dir(&stage);
            },
        )
        .unwrap()
    else {
        panic!("the producer should start");
    };
    let retired = producer.retire(*started).unwrap();
    assert!(matches!(retired.finished().ended, Ended::Exited(status) if status.success()));
    (retired, writer, reg)
}

fn prepare(fixture: &Shared) -> (Publication, PathBuf) {
    let (retired, writer, reg) = produce(fixture);
    let stage = writer.path().to_owned();
    let backing = retired.output_provider_root(&writer).unwrap();
    let mut publication = seal(&backing, &reg);
    let read = publication.source.claim(&publication.pins, &reg).unwrap();
    let done = retired.finish_output(writer, &read).unwrap();
    assert_eq!(done.result(), Some(&Verdict::Pass));
    publication
        .pins
        .publish(
            &publication.generation,
            &reg,
            fixture.readers.iter().cloned(),
        )
        .unwrap();
    (publication, stage)
}

fn seal(backing: &OutputProviderRoot, registration: &Registration) -> Publication {
    seal_bytes(backing, registration, DATA)
}

fn seal_bytes(
    backing: &OutputProviderRoot,
    registration: &Registration,
    bytes: &[u8],
) -> Publication {
    let lane = LanePool::new(ProjectId::explicit("proof").unwrap(), NonZeroU16::MIN)
        .choose(BuildKey([1; 32]), &[LaneStatus::Empty])
        .unwrap()
        .unwrap()
        .lane;
    let mut pins = LanePins::open(
        lane,
        RunId::new("epoch").unwrap(),
        backing.control(),
        backing.identity(),
    )
    .unwrap();
    let generation = pins.begin_write(registration.clone()).unwrap();
    let parent = File::open(backing.parent()).unwrap();
    let owner = (&generation, registration);
    let mut mirror = Mirror::create(&mut pins, owner, parent, OsStr::new("mirror")).unwrap();
    let snapshot = Snapshot::new([(
        "studio/witness".into(),
        Source::File {
            bytes,
            executable: false,
        },
    )])
    .unwrap();
    mirror.prepare(&generation, &snapshot).unwrap();
    pins.expect_source(
        &generation,
        registration,
        SourceIntent {
            manifest: snapshot.manifest().digest(),
            policy: [23; 32],
            logical_root: VIEW.into(),
        },
    )
    .unwrap();
    let mount = MountIntent::plan(backing.parent()).unwrap();
    let source = mirror
        .publish(
            &mut pins,
            owner,
            &mount,
            Path::new(VIEW),
            [23; 32],
            backing.snapshot_limit(),
        )
        .unwrap();
    Publication {
        pins,
        generation,
        source,
        mirror,
    }
}

fn reader_argv(fixture: &Shared) -> [OsString; 9] {
    [
        std::env::current_exe().unwrap().into_os_string(),
        "--exact".into(),
        "processes::helper".into(),
        "--quiet".into(),
        "--test-threads=1".into(),
        "--".into(),
        "fgq-verify-output".into(),
        fixture.fixture.clone().into_os_string(),
        serde_json::to_string(&fixture.generation).unwrap().into(),
    ]
}

fn run_reader(
    fixture: &Shared,
    job: AdmittedJob,
    pins: &mut LanePins,
    generation: &Generation,
) -> (Ended, Job) {
    run_reader_command(job, pins, generation, &reader_argv(fixture), |_| {})
}

fn run_reader_command(
    mut job: AdmittedJob,
    pins: &mut LanePins,
    generation: &Generation,
    argv: &[OsString],
    setup: impl FnOnce(&mut Command),
) -> (Ended, Job) {
    let registration = job.grant().registration;
    pins.start_reader(generation, registration.clone()).unwrap();
    let Launch::Started(started) = job.launch("view", argv, setup).unwrap() else {
        panic!("a protected reader should start");
    };
    let retired = job.retire(*started).unwrap();
    let ended = retired.finished().ended.clone();
    let result = retired.finish(Verdict::Pass).unwrap();
    pins.reader_retired(generation, &registration).unwrap();
    (ended, result)
}

fn read_shared(fixture: &Shared, job: AdmittedJob, pins: &mut LanePins, generation: &Generation) {
    let (ended, done) = run_reader(fixture, job, pins, generation);
    assert!(
        matches!(ended, Ended::Exited(status) if status.success()),
        "{ended:?}"
    );
    assert_eq!(done.result(), Some(&Verdict::Pass));
}

pub(crate) fn verify_output_fixture(args: &[OsString]) {
    let [root, id] = args else {
        panic!("output fixture arguments");
    };
    let id: GenerationId = serde_json::from_str(id.to_str().unwrap()).unwrap();
    let mut queue = helper::queue(Path::new(root));
    queue.store = queue.store.activate_jobs().unwrap().store().unwrap();
    let lease = queue.enclosing().unwrap().expect("the owning reader lease");
    let view = lease.verify_output_view(&id, OutputRole::Reader).unwrap();
    assert_eq!(fs::read(view.root().join("studio/witness")).unwrap(), DATA);
    assert!(fs::write(view.root().join("studio/witness"), b"mutated").is_err());
    assert!(lease.verify_output_view(&id, OutputRole::Producer).is_err());
    fs::write(Path::new(root).join("reader.ok"), b"verified").unwrap();
    if let Some(claim) = std::env::var_os("FGQ_TEST_SHARED_CLAIM_TO_HIDE") {
        let claim = PathBuf::from(claim);
        fs::rename(&claim, claim.with_extension("hidden")).unwrap();
    }
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn the_last_reader_has_room_and_keeps_its_exact_sealed_output() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (
        Publication {
            mut pins,
            generation,
            mut source,
            mut mirror,
        },
        stage,
    ) = prepare(&f);
    let first = grant(f.reader(0));
    let JobAdmission::Waiting { job: second, .. } = f.reader(1).poll().unwrap() else {
        panic!("the simultaneous readers must exceed the fixture's memory budget");
    };
    read_shared(&f, first, &mut pins, &generation);
    assert!(
        f.ledger.retire_output(&f.generation).is_err(),
        "the waiting reader still pins the output"
    );
    assert!(
        f.competitor().is_err(),
        "an unrelated request cannot take the reader reservation"
    );
    read_shared(&f, grant(second), &mut pins, &generation);

    assert!(
        f.ledger.retire_output(&f.generation).is_err(),
        "the physical provider is still live"
    );
    assert!(stage.is_dir());
    pins.begin_retirement(&generation).unwrap();
    source.retire(&mut pins).unwrap();
    mirror.evict(&mut pins, &generation).unwrap();
    pins.finish_retirement(&generation).unwrap();
    drop(source);
    drop(mirror);
    drop(pins);
    f.ledger.retire_output(&f.generation).unwrap();
    assert!(!stage.exists());
    f.ledger.drain_invocation(&f.invocation).unwrap();
    f.competitor().unwrap().release().unwrap();
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_dead_producer_coordinator_leaves_a_recoverable_provider() {
    assert_abandoned_output_recovered("protecting");
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_dead_reader_coordinator_leaves_a_recoverable_provider() {
    assert_abandoned_output_recovered("published");
}

fn assert_abandoned_output_recovered(cut: &str) {
    let _one = serial();
    let dir = disk_fixture();
    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "processes::helper",
            "--",
            "fgq-abandon-output",
            cut,
        ])
        .arg(dir.path())
        .status()
        .unwrap();
    assert!(status.success());
    let (generation, stage): (GenerationId, PathBuf) =
        serde_json::from_slice(&fs::read(dir.path().join("generation.json")).unwrap()).unwrap();
    assert!(stage.starts_with(dir.path().join(".fastgate-outputs")));
    assert!(stage.join("studio/witness").exists());
    assert_eq!(
        fs::read_dir(stage.join(".fastgate-provider/payload"))
            .unwrap()
            .count(),
        2,
        "the abandoned mount and the mirror stage survived the child"
    );

    let queue = helper::queue(dir.path());
    let ledger = queue
        .store
        .activate_jobs()
        .unwrap()
        .activate_outputs()
        .unwrap();
    let store = ledger.store().unwrap();
    store.cleanup();
    ledger.retire_output(&generation).unwrap();
    assert!(!stage.exists());
    ledger.drain_invocation(generation.invocation()).unwrap();
}

pub(crate) fn abandon_output_fixture(cut: &OsStr, root: &Path) -> ! {
    let fixture = Shared::new(root);
    match cut.to_str().unwrap() {
        "protecting" => {
            let (retired, writer, registration) = produce(&fixture);
            let backing = retired.output_provider_root(&writer).unwrap();
            let publication = seal(&backing, &registration);
            let _source = publication
                .source
                .claim(&publication.pins, &registration)
                .unwrap();
            write_generation_and_exit(&fixture, writer.path());
        }
        "published" => {
            let (_publication, stage) = prepare(&fixture);
            write_generation_and_exit(&fixture, &stage);
        }
        _ => panic!("unknown abandonment cut"),
    }
}

fn write_generation_and_exit(fixture: &Shared, stage: &Path) -> ! {
    fs::write(
        fixture.fixture.join("generation.json"),
        serde_json::to_vec(&(&fixture.generation, stage)).unwrap(),
    )
    .unwrap();
    std::process::exit(0);
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn an_expired_generation_frees_its_room_even_if_the_coordinator_is_live() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::with_deadline(dir.path(), Instant::now() + Duration::from_secs(6));
    let (publication, stage) = prepare(&f);
    drop(publication);
    let first = f.reader(0);
    let unrelated = RunId::new("unrelated").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    f.ledger
        .register_job(
            unrelated.clone(),
            f.invocation.clone(),
            "view".into(),
            deadline,
        )
        .unwrap();

    let mut waited = false;
    let next = f
        .queue
        .admit(f.competing_request(), Wait::Until(deadline), &mut |_| {
            waited = true
        })
        .unwrap();
    assert!(
        waited,
        "the retained debit must block this admission before expiry"
    );
    assert!(
        !stage.exists(),
        "the debit is released only once cleanup finishes"
    );
    next.release().unwrap();

    let JobAdmission::NotRun(first) = first.poll().unwrap() else {
        panic!("the exact expired ticket should receive the stored non-start");
    };
    assert!(matches!(first.result(), Some(Verdict::NotRun(_))));
    let blocked = f.ledger.job(&f.readers[1], &f.invocation).unwrap();
    assert!(matches!(blocked.result(), Some(Verdict::NotRun(_))));
    f.ledger.ready_job(&unrelated, &f.invocation).unwrap();
}

#[test]
fn an_unpublished_output_is_removed_when_its_reader_cannot_start() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::with_deadline(dir.path(), Instant::now() + Duration::from_secs(4));
    let producer = grant(f.submit(
        f.generation.producer(),
        1 << 30,
        JobOutputs {
            produces: Some(&f.generation),
            reads: &[],
        },
    ));
    let writer = producer.fund_output(&f.generation).unwrap();
    producer.finish_unstarted("fixture stopped".into()).unwrap();

    let mut waited = false;
    let next = f
        .queue
        .admit(
            f.competing_request(),
            Wait::Until(Instant::now() + Duration::from_secs(20)),
            &mut |_| waited = true,
        )
        .unwrap();
    assert!(waited);
    assert!(!writer.path().exists());
    for reader in &f.readers {
        let blocked = f.ledger.job(reader, &f.invocation).unwrap();
        assert!(matches!(blocked.result(), Some(Verdict::NotRun(_))));
    }
    next.release().unwrap();
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_successful_reader_is_unjudged_when_its_published_digest_disagrees() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (mut publication, stage) = prepare(&f);
    let claim = f.ledger.root().join("output-prepare.json");
    let producer = f.ledger.root().join("job-prepare.json");
    let mut output = evidence(&claim);
    let mut result = evidence(&producer);
    let old = output["phase"]["seal"][0].as_u64().unwrap();
    output["phase"]["seal"][0] = (old ^ 1).into();
    result["phase"]["detail"]["view"]["content"][0] = (old ^ 1).into();
    save_evidence(&claim, &output);
    save_evidence(&producer, &result);

    let (ended, done) = run_reader(
        &f,
        grant(f.reader(0)),
        &mut publication.pins,
        &publication.generation,
    );
    assert!(
        matches!(
            ended,
            Ended::Retired(ref reason) if reason.contains("shared output digest changed")
        ),
        "{ended:?}"
    );
    assert!(matches!(done.result(), Some(Verdict::Unjudged(_))));
    assert!(f.fixture.join("reader.ok").is_file());
    retire_with_unused_reader(&f, publication, &stage);
}

fn retire_with_unused_reader(f: &Shared, publication: Publication, stage: &Path) {
    let unused = f.reader(1);
    f.queue.cancel_job(unused.registration()).unwrap();
    drop(unused);
    drop(publication);
    f.ledger.retire_output(&f.generation).unwrap();
    assert!(!stage.exists());
    f.ledger.drain_invocation(&f.invocation).unwrap();
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_stale_checkout_copy_cannot_pass_without_an_output_view_receipt() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (mut publication, stage) = prepare(&f);
    fs::create_dir(f.checkout.join("studio")).unwrap();
    fs::write(f.checkout.join("studio/witness"), b"stale").unwrap();
    let cmd = [
        "sh".into(),
        "-ec".into(),
        "printf stale > expected && cmp -s expected studio/witness && touch read-stale".into(),
    ];
    let (ended, done) = run_reader_command(
        grant(f.reader(0)),
        &mut publication.pins,
        &publication.generation,
        &cmd,
        |proc| {
            proc.current_dir(&f.checkout);
        },
    );
    assert!(f.checkout.join("read-stale").is_file());
    assert!(matches!(ended, Ended::Retired(why) if why.contains("was not entered")));
    assert!(matches!(done.result(), Some(Verdict::Unjudged(_))));
    retire_with_unused_reader(&f, publication, &stage);
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn a_reader_cannot_pass_after_its_expected_output_claim_disappears() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (mut publication, stage) = prepare(&f);
    let path = f.ledger.root().join("output-prepare.json");
    let (ended, done) = run_reader_command(
        grant(f.reader(0)),
        &mut publication.pins,
        &publication.generation,
        &reader_argv(&f),
        |proc| {
            proc.env("FGQ_TEST_SHARED_CLAIM_TO_HIDE", &path);
        },
    );
    assert!(f.fixture.join("reader.ok").is_file());
    assert!(
        matches!(ended, Ended::Retired(why) if why.contains("required shared output claim is missing"))
    );
    assert!(matches!(done.result(), Some(Verdict::Unjudged(_))));
    fs::rename(path.with_extension("hidden"), &path).unwrap();
    retire_with_unused_reader(&f, publication, &stage);
}

fn evidence(path: &Path) -> serde_json::Value {
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

fn save_evidence(path: &Path, evidence: &serde_json::Value) {
    assert!(matches!(
        fast_gate_home::atomic::write(path, &serde_json::to_vec(evidence).unwrap()).unwrap(),
        fast_gate_home::atomic::Written::Durable
    ));
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn equal_sized_edits_to_both_views_cannot_change_the_retired_writers_seal() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (retired, writer, registration) = produce(&f);
    let stage = writer.path().to_owned();
    let changed = vec![b'X'; DATA.len()];
    fs::write(stage.join("studio/witness"), &changed).unwrap();
    let backing = retired.output_provider_root(&writer).unwrap();
    let publication = seal_bytes(&backing, &registration, &changed);
    let source = publication
        .source
        .claim(&publication.pins, &registration)
        .unwrap();
    let fault = retired.finish_output(writer, &source).unwrap_err();
    assert!(fault.cause.contains("changed after retirement"), "{fault}");
    let settled = f
        .ledger
        .job(f.generation.producer(), &f.invocation)
        .unwrap();
    assert!(matches!(settled.result(), Some(Verdict::Unjudged(_))));
    drop(publication);
    f.ledger
        .close_invocation(
            &f.invocation,
            fast_gate_queue::jobs::invocation::Close::Stop("fixture stop".into()),
        )
        .unwrap();
    let _ = f.ledger.drain_invocation(&f.invocation);
    f.ledger.retire_output(&f.generation).unwrap();
    assert!(!stage.exists());
}

#[test]
#[ignore = "requires a locally approved unprivileged FUSE mount"]
fn the_only_durable_pass_also_contains_the_published_view() {
    let _one = serial();
    let dir = disk_fixture();
    let f = Shared::new(dir.path());
    let (publication, stage) = prepare(&f);
    let output = evidence(&f.ledger.root().join("output-prepare.json"));
    let producer = evidence(&f.ledger.root().join("job-prepare.json"));
    assert_eq!(output["phase"]["phase"], "protecting");
    assert_eq!(producer["phase"]["phase"], "published");
    assert_eq!(
        producer["phase"]["detail"]["view"]["content"],
        output["phase"]["seal"]
    );
    let first = grant(f.reader(0));
    first.finish_unstarted("fixture done".into()).unwrap();
    retire_with_unused_reader(&f, publication, &stage);
}
