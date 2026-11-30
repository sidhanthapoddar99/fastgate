use super::*;
use fast_gate_cache::LaneSource;
use fast_gate_home::{Area, Reader, store::MIGRATIONS};
use fast_gate_process::sandbox::launch::{Command, MOUNTED_HELPER, Pending};
use fast_gate_queue::{
    Lease,
    lanes::{BuildKey, LanePins, LanePool, LaneStatus, Mirror, Snapshot, Source, SourceGrant},
};
use std::{
    ffi::OsStr,
    fs::File,
    num::{NonZeroU16, NonZeroU64},
    time::Instant,
};

const CAP: NonZeroU64 = NonZeroU64::new(1 << 20).unwrap();
const LOGICAL: &str = "/lane-source";

#[test]
#[ignore = "requires the native FUSE provider and an unprivileged namespace entry"]
fn a_real_registered_publication_can_certify_and_reuse_a_command() {
    let helper = fixture_path("FAST_GATE_TEST_CACHE_HELPER");
    let command = fixture_path("FAST_GATE_TEST_CACHE_COMMAND");
    let f = Fixture::new();
    let queue = f.queue();
    let first = identity("fuse-first");
    let second = identity("fuse-hit");
    let mut writer = reserve(&queue, &f, &first);
    let second_id = RunId::new(&second.run_id).unwrap();
    let lane = LanePool::new(f.project.clone(), NonZeroU16::new(1).unwrap())
        .choose(BuildKey([0; 32]), &[LaneStatus::Empty])
        .unwrap()
        .unwrap()
        .lane;
    let mut pins = LanePins::empty(lane.clone(), RunId::new("fuse-epoch").unwrap());
    let root = File::open(f.dir.path()).unwrap();
    let mut mirror = Mirror::create(lane, &root, OsStr::new("source")).unwrap();
    let registration = writer.registration();
    let generation = pins.begin_write(registration.clone()).unwrap();
    let bytes = fs::read(command).unwrap();
    let snapshot = source(&bytes);
    mirror.prepare(&generation, &snapshot).unwrap();
    let mut publication = mirror
        .publish(
            &pins,
            (&generation, &registration),
            f.dir.path(),
            Path::new(LOGICAL),
            [12; 32],
            CAP,
        )
        .expect("publish protected source through FUSE");
    let mut keyed_inputs = f.inputs.clone();
    keyed_inputs.insert(Input {
        path: ".".into(),
        kind: InputKind::WorkingDirectory,
    });
    let mut context = context("input");
    context.fast_gate_binary = Sha256::digest(fs::read(&helper).unwrap()).into();
    let wall_ms = certify(
        &f,
        &mut writer,
        &publication.claim(&pins, &registration).unwrap(),
        &first,
        &keyed_inputs,
        &context,
        &helper,
    );
    pins.publish(&generation, &registration, [second_id])
        .unwrap();
    let reader = reserve(&queue, &f, &second);
    let reader_id = reader.registration();
    pins.start_reader(&generation, reader_id.clone()).unwrap();
    check_hit(
        &f,
        &publication.claim(&pins, &reader_id).unwrap(),
        &first,
        &second,
        &keyed_inputs,
        &context,
    );
    check_accounting(&f, &second, wall_ms);
    drop(reader);
    pins.reader_retired(&generation, &reader_id).unwrap();
    pins.begin_retirement(&generation).unwrap();
    publication
        .retire(&pins)
        .expect("unmount after the last pinned use");
    pins.finish_retirement(&generation).unwrap();
}

fn fixture_path(name: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("missing {name}"))
}

fn reserve(queue: &Queue, f: &Fixture, run: &RunIdentity) -> Lease {
    queue
        .admit(request(run, f.dir.path()), Wait::yes(), &mut |_| {})
        .expect("fund the exact source generation consumer")
}

fn source(command: &[u8]) -> Snapshot<'_> {
    Snapshot::new([
        (
            "command".into(),
            Source::File {
                bytes: command,
                executable: true,
            },
        ),
        (
            "input".into(),
            Source::File {
                bytes: b"A",
                executable: false,
            },
        ),
    ])
    .expect("source manifest")
}

fn certify(
    f: &Fixture,
    lease: &mut Lease,
    grant: &SourceGrant<'_>,
    run: &RunIdentity,
    inputs: &BTreeSet<Input>,
    context: &Context<'_>,
    helper: &Path,
) -> u64 {
    let source = LaneSource::from_grant(grant, CAP).expect("registered read-only source");
    let keys = f.home.case_keys().expect("pass keys");
    let now = SystemTime::now() + Duration::from_secs(3);
    let ready = Prepared::start(&source, run, context, inputs, &keys, now).expect("prepare key");
    let cache = f.cache();
    assert!(matches!(
        ready.lookup(&cache, now, true).unwrap(),
        Lookup::Miss(_)
    ));
    let program = Path::new(LOGICAL).join("command");
    let mut recorder = Recorder::new(source.observation_policy(), run.clone());
    recorder.protected_payload(MOUNTED_HELPER.into(), program.clone());
    let tracer = recorder
        .begin_mounted(None, &f.dir.path().join("trace-pipe"))
        .unwrap()
        .expect("host strace");
    let requested = grant.mount_request(CAP).unwrap();
    let mut launch = Pending::new(
        &Command {
            helper,
            provider: requested.provider(),
            logical_root: requested.logical_root(),
            private_shm_bytes: requested.private_shm_bytes(),
            program: &program,
            args: &["input".into()],
            trace_pipe: tracer
                .mount_from()
                .map(|from| (from, Path::new(fast_gate_observe::MOUNTED_TRACE))),
        },
        &tracer.prefix(),
    )
    .expect("the one namespace entry");
    let stdin = launch.take_stdin().expect("private ready/exec handshake");
    let Launch::Started(started) = lease
        .launch(launch.argv(), |cmd| {
            cmd.stdin(stdin).stdout(Stdio::null());
        })
        .expect("supervise the producer")
    else {
        panic!("the producer was cancelled")
    };
    let proof = grant.authorize_launch(launch, Instant::now() + Duration::from_secs(5));
    let finished = started.wait().expect("verify retirement");
    let proof = proof.unwrap_or_else(|why| panic!("protected setup: {why}: {finished:?}"));
    let Ended::Exited(exit) = finished.ended else {
        panic!("the command failed to start: {finished:?}")
    };
    recorder.ended(tracer, exit.code(), finished.left != 0);
    let observed = recorder.finish();
    let candidate = source
        .certify(
            &ready,
            &proof,
            &finished,
            exit.success(),
            Some(&observed),
            now,
        )
        .unwrap_or_else(|why| panic!("{why:?}: {observed:?}"));
    f.publish(
        &ready,
        run,
        &finished,
        Staged::from_run(&f.project, vec![candidate]).unwrap(),
    );
    assert!(matches!(
        ready.lookup(&cache, now, true).unwrap(),
        Lookup::Hit(pass) if pass.wall_ms == Some(finished.wall_ms)
    ));
    finished.wall_ms
}

fn check_hit(
    f: &Fixture,
    grant: &SourceGrant<'_>,
    owner: &RunIdentity,
    run: &RunIdentity,
    inputs: &BTreeSet<Input>,
    context: &Context<'_>,
) {
    let source = LaneSource::from_grant(grant, CAP).unwrap();
    let keys = f.home.case_keys().unwrap();
    let now = SystemTime::now();
    let ready = Prepared::start(&source, run, context, inputs, &keys, now).unwrap();
    let cache = f.cache();
    assert!(matches!(
        ready.credit_hit(&cache, now, false).unwrap(),
        Lookup::Miss(_)
    ));
    for _ in 0..2 {
        assert!(matches!(
            ready.credit_hit(&cache, now, true).unwrap(),
            Lookup::Hit(pass) if pass.run_id == owner.run_id
        ));
    }
    println!("a second registered FUSE reader reused the retired traced pass");
}

fn check_accounting(f: &Fixture, hit: &RunIdentity, wall_ms: u64) {
    let reader = Reader::open(&f.home.path(Area::Store), MIGRATIONS).expect("home hit store");
    let mut query = reader
        .connection()
        .prepare("SELECT project, run_id, target, lane, wall_ms FROM cache_hit")
        .unwrap();
    let mut rows = query.query([]).unwrap();
    let row = rows.next().unwrap().expect("one credited hit");
    assert_eq!(row.get::<_, String>(0).unwrap(), f.project.as_str());
    assert_eq!(row.get::<_, String>(1).unwrap(), hit.run_id);
    assert_eq!(row.get::<_, String>(2).unwrap(), hit.target);
    assert_eq!(row.get::<_, String>(3).unwrap(), hit.lane);
    assert_eq!(
        row.get::<_, i64>(4).unwrap(),
        i64::try_from(wall_ms).unwrap()
    );
    assert!(rows.next().unwrap().is_none());
}
