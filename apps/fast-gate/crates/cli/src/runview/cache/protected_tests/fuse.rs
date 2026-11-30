use super::*;
use fast_gate_cache::{CommandRecipe, LaneSource};
use fast_gate_home::{Area, Reader, store::MIGRATIONS};
use fast_gate_process::sandbox::launch::{Command, Pending};
use fast_gate_queue::{
    Lease,
    lanes::{BuildKey, LanePins, LanePool, LaneStatus, Mirror, Snapshot, Source, SourceGrant},
};
use std::{
    ffi::OsStr,
    fs::File,
    num::{NonZeroU16, NonZeroU64},
    os::{fd::OwnedFd, unix::net::UnixStream},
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
    let duplex = identity("fuse-duplex");
    let held = identity("fuse-stalled-ready");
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
    let environment = BTreeMap::from([("FAST_GATE_TEST_VALUE".into(), "bound".into())]);
    let mut context = context("input");
    context.environment = &environment;
    context.fast_gate_binary = Sha256::digest(fs::read(&helper).unwrap()).into();
    let wall_ms = certify(
        &f,
        &mut writer,
        &publication.claim(&pins, &registration).unwrap(),
        &first,
        &keyed_inputs,
        &recipe(&context, &helper, &argv()),
    );
    let duplex_id = RunId::new(&duplex.run_id).unwrap();
    let held_id = RunId::new(&held.run_id).unwrap();
    pins.publish(&generation, &registration, [second_id, duplex_id, held_id])
        .unwrap();
    let mut reader = reserve(&queue, &f, &second);
    let reader_id = reader.registration();
    pins.start_reader(&generation, reader_id.clone()).unwrap();
    check_hit(
        &f,
        &publication.claim(&pins, &reader_id).unwrap(),
        &first,
        &second,
        &keyed_inputs,
        &recipe(&context, &helper, &argv()),
    );
    check_accounting(&f, &second, wall_ms);
    let inputs = keyed_inputs
        .into_iter()
        .chain([Input {
            path: ".".into(),
            kind: InputKind::Metadata,
        }])
        .collect();
    let grant = publication.claim(&pins, &reader_id).unwrap();
    deny_namespace_metadata(
        &f,
        &mut reader,
        &grant,
        &second,
        &inputs,
        &recipe(
            &context,
            &helper,
            &["input".into(), "statx".into(), "mount-id".into()],
        ),
    );
    drop(reader);
    pins.reader_retired(&generation, &reader_id).unwrap();
    let mut reader = reserve(&queue, &f, &duplex);
    let reader_id = reader.registration();
    pins.start_reader(&generation, reader_id.clone()).unwrap();
    deny_duplex(
        &mut reader,
        &publication.claim(&pins, &reader_id).unwrap(),
        &recipe(&context, &helper, &argv()),
    );
    drop(reader);
    pins.reader_retired(&generation, &reader_id).unwrap();
    let mut reader = reserve(&queue, &f, &held);
    let reader_id = reader.registration();
    pins.start_reader(&generation, reader_id.clone()).unwrap();
    deny_stalled_authorization(
        &mut reader,
        &publication.claim(&pins, &reader_id).unwrap(),
        &recipe(&context, &helper, &argv()),
    );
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

fn recipe<'a>(
    context: &'a Context<'a>,
    helper: &'a Path,
    args: &'a [OsString],
) -> CommandRecipe<'a> {
    CommandRecipe {
        context,
        helper,
        program: Path::new("command"),
        args,
    }
}

fn argv() -> [OsString; 2] {
    ["input".into(), "check-environment".into()]
}

fn certify(
    f: &Fixture,
    lease: &mut Lease,
    grant: &SourceGrant<'_>,
    run: &RunIdentity,
    inputs: &BTreeSet<Input>,
    recipe: &CommandRecipe<'_>,
) -> u64 {
    let source = LaneSource::from_grant(grant, CAP, Instant::now() + Duration::from_secs(20))
        .expect("registered read-only source");
    let cache = f.cache();
    let now = SystemTime::now() + Duration::from_secs(3);
    let prepare = || {
        source
            .prepare_command(run, recipe, inputs, &cache, now)
            .expect("prepare key")
    };
    assert!(matches!(
        prepare().lookup(now, true).unwrap(),
        Lookup::Miss(_)
    ));
    let deadline = Instant::now() + Duration::from_secs(15);
    let fifo = f.dir.path().join("trace-pipe");
    let mut unrelated = reserve(&f.queue(), f, &identity("another-queue-launch"));
    let why = prepare()
        .execute(&mut unrelated, &fifo, deadline)
        .unwrap_err();
    assert!(why.0.contains("another queue lease"), "{why:?}");
    reject_wrong_target(&source, lease, run, recipe, inputs, &cache, &fifo);
    let candidate = prepare()
        .execute(lease, &fifo, deadline)
        .expect("retired sealed command");
    let wall_ms = candidate.wall_ms();
    let published = cache.publish(candidate, SystemTime::now()).unwrap();
    assert_eq!(published.wall_ms, Some(wall_ms));
    wall_ms
}

fn reject_wrong_target(
    source: &LaneSource<'_>,
    lease: &mut Lease,
    run: &RunIdentity,
    command: &CommandRecipe<'_>,
    inputs: &BTreeSet<Input>,
    cache: &Cache,
    fifo: &Path,
) {
    let wrong = RunIdentity {
        target: "other-target".into(),
        ..run.clone()
    };
    let context = Context {
        unit: &wrong.target,
        ..*command.context
    };
    let command = recipe(&context, command.helper, command.args);
    let prepared = source
        .prepare_command(
            &wrong,
            &command,
            inputs,
            cache,
            SystemTime::now() + Duration::from_secs(3),
        )
        .unwrap();
    let why = prepared
        .execute(lease, fifo, Instant::now() + Duration::from_secs(5))
        .unwrap_err();
    assert!(why.0.contains("another queue target"), "{why:?}");
}

fn check_hit(
    f: &Fixture,
    grant: &SourceGrant<'_>,
    owner: &RunIdentity,
    run: &RunIdentity,
    inputs: &BTreeSet<Input>,
    command: &CommandRecipe<'_>,
) {
    let source =
        LaneSource::from_grant(grant, CAP, Instant::now() + Duration::from_secs(20)).unwrap();
    let cache = f.cache();
    let now = SystemTime::now();
    let foreign = Cache::open(&f.home, &ProjectId::explicit("another-project").unwrap()).unwrap();
    let rejected = source
        .prepare_command(run, command, inputs, &foreign, now)
        .err()
        .expect("a grant in the other project cannot use this store");
    assert!(rejected.0.contains("another cache project"));
    let ready = source
        .prepare_command(run, command, inputs, &cache, now)
        .unwrap();
    for args in [
        ["other".into(), "check-environment".into()],
        ["input".into(), "different-argument".into()],
    ] {
        let altered = recipe(command.context, command.helper, &args);
        let other = source
            .prepare_command(run, &altered, inputs, &cache, now)
            .unwrap();
        assert!(matches!(other.lookup(now, true).unwrap(), Lookup::Miss(_)));
    }
    let wrong_environment = BTreeMap::new();
    let altered = Context {
        environment: &wrong_environment,
        ..*command.context
    };
    let altered = recipe(&altered, command.helper, command.args);
    let other = source
        .prepare_command(run, &altered, inputs, &cache, now)
        .unwrap();
    assert!(matches!(other.lookup(now, true).unwrap(), Lookup::Miss(_)));
    assert!(matches!(
        ready.credit_hit(now, false).unwrap(),
        Lookup::Miss(_)
    ));
    for _ in 0..2 {
        assert!(matches!(
            ready.credit_hit(now, true).unwrap(),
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

fn deny_namespace_metadata(
    f: &Fixture,
    lease: &mut Lease,
    grant: &SourceGrant<'_>,
    run: &RunIdentity,
    paths: &BTreeSet<Input>,
    recipe: &CommandRecipe<'_>,
) {
    let mount = grant.mount_request(CAP).unwrap();
    assert_ne!(
        probe_mount_id(mount.provider()),
        probe_mount_id(mount.provider())
    );
    let source =
        LaneSource::from_grant(grant, CAP, Instant::now() + Duration::from_secs(20)).unwrap();
    let cache = f.cache();
    let now = SystemTime::now() + Duration::from_secs(3);
    let prepare = || {
        source
            .prepare_command(run, recipe, paths, &cache, now)
            .unwrap()
    };
    let why = prepare()
        .execute(
            lease,
            &f.dir.path().join("trace-metadata"),
            Instant::now() + Duration::from_secs(15),
        )
        .unwrap_err();
    assert!(why.0.contains("metadata from the entered view"), "{why:?}");
    assert!(matches!(
        prepare().lookup(now, true).unwrap(),
        Lookup::Miss(_)
    ));
}

fn probe_mount_id(provider: &Path) -> Vec<u8> {
    let output = std::process::Command::new("/usr/bin/bwrap")
        .env_clear()
        .args(["--unshare-user", "--ro-bind"])
        .arg(provider)
        .args([
            LOGICAL,
            "--chdir",
            LOGICAL,
            "--",
            "/lane-source/command",
            "input",
            "statx",
            "mount-id",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout.len(), 8);
    output.stdout
}

fn deny_duplex(lease: &mut Lease, grant: &SourceGrant<'_>, recipe: &CommandRecipe<'_>) {
    let mut launch = pending_without_trace(grant, recipe);
    let stdin = launch.take_stdin().unwrap();
    let (_other, duplex) = UnixStream::pair().unwrap();
    let Launch::Started(started) = lease
        .launch(launch.argv(), |cmd| {
            cmd.env_clear()
                .stdin(stdin)
                .stdout(Stdio::from(OwnedFd::from(duplex)))
                .stderr(Stdio::null());
        })
        .unwrap()
    else {
        panic!("the fixture never launched")
    };
    let proof = grant.authorize_launch(launch, Instant::now() + Duration::from_secs(15));
    let finished = started.wait().unwrap();
    assert!(proof.is_err(), "a duplex descriptor must fail before READY");
    assert!(matches!(finished.ended, Ended::Exited(status) if !status.success()));
}

fn pending_without_trace(grant: &SourceGrant<'_>, recipe: &CommandRecipe<'_>) -> Pending {
    let mount = grant.mount_request(CAP).unwrap();
    Pending::new(
        &Command {
            helper: recipe.helper,
            helper_digest: recipe.context.fast_gate_binary,
            provider: mount.provider(),
            logical_root: mount.logical_root(),
            private_shm_bytes: mount.private_shm_bytes(),
            program: &mount.logical_root().join(recipe.program),
            args: recipe.args,
            environment: recipe.context.environment,
            trace_pipe: None,
        },
        &[],
    )
    .unwrap()
}

fn deny_stalled_authorization(
    lease: &mut Lease,
    grant: &SourceGrant<'_>,
    recipe: &CommandRecipe<'_>,
) {
    let mut launch = pending_without_trace(grant, recipe);
    let stdin = launch.take_stdin().unwrap();
    let Launch::Started(started) = lease
        .launch(launch.argv(), |cmd| {
            cmd.env_clear()
                .stdin(stdin)
                .stdout(Stdio::null())
                .stderr(Stdio::null());
        })
        .unwrap()
    else {
        panic!("the fixture never launched")
    };
    let (release, held) = std::sync::mpsc::sync_channel(1);
    let mut ready = false;
    let deadline = Instant::now() + Duration::from_secs(3);
    let proof = launch.authorize(deadline, |root| {
        ready = true;
        let mount_pin = rustix::io::fcntl_dupfd_cloexec(root, 0)?;
        fast_gate_observe::probe::within(deadline, move || {
            let _pin = mount_pin;
            let _ = held.recv();
        })
    });
    let finished = started.wait().unwrap();
    assert!(
        ready,
        "the helper reached READY before the stalled provider check"
    );
    assert_eq!(
        proof
            .err()
            .expect("the held callback cannot authorize exec")
            .kind(),
        std::io::ErrorKind::TimedOut
    );
    assert!(matches!(finished.ended, Ended::Exited(status) if !status.success()));
    release.send(()).unwrap();
}
