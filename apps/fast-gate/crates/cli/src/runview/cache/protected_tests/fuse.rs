use super::*;
use fast_gate_cache::{CommandRecipe, LaneSource};
use fast_gate_process::{
    deadline::MonotonicDeadline,
    sandbox::launch::{Command, DeclaredFacts, Pending},
};
use fast_gate_queue::{
    Lease,
    lanes::{
        BuildKey, LanePins, LanePool, LaneStatus, Mirror, MountIntent, Snapshot, Source,
        SourceGrant, SourceIntent,
    },
};
use std::{
    ffi::OsStr,
    fs::File,
    num::{NonZeroU16, NonZeroU64},
    os::{
        fd::{AsFd, BorrowedFd, OwnedFd},
        unix::{fs::DirBuilderExt, net::UnixStream},
    },
    time::Instant,
};

const CAP: NonZeroU64 = NonZeroU64::new(1 << 20).unwrap();
const LOGICAL: &str = "/lane-source";

#[test]
#[ignore = "requires the native FUSE provider and an unprivileged namespace entry"]
fn a_real_registered_publication_runs_again_with_unbound_ambient_inputs() {
    let helper = fixture_path("FAST_GATE_TEST_CACHE_HELPER");
    let command = fixture_path("FAST_GATE_TEST_CACHE_COMMAND");
    let f = Fixture::new();
    let mut queue = f.queue();
    queue.scopes = true;
    queue.cgroups = fast_gate_queue::machine::cgroup::bounds().unwrap();
    let first = identity("fuse-first");
    let second = identity("fuse-repeat");
    let metadata = identity("fuse-metadata");
    let duplex = identity("fuse-duplex");
    let held = identity("fuse-stalled-ready");
    let wrong_trace = identity("fuse-wrong-trace");
    let changed_machine = identity("fuse-changed-machine");
    let argv_binding = identity("fuse-argv-binding");
    let mut writer = reserve(&queue, &f, &first);
    let second_id = RunId::new(&second.run_id).unwrap();
    let lane = LanePool::new(f.project.clone(), NonZeroU16::new(1).unwrap())
        .choose(BuildKey([0; 32]), &[LaneStatus::Empty])
        .unwrap()
        .unwrap()
        .lane;
    let lane_root = f.dir.path().join("lane");
    fs::DirBuilder::new()
        .mode(0o700)
        .create(&lane_root)
        .unwrap();
    let control = lane_root.join("control");
    fs::create_dir(&control).unwrap();
    let control_identity = MountIntent::plan(&control).unwrap().parent_identity();
    let mut pins = LanePins::open(
        lane,
        RunId::new("fuse-epoch").unwrap(),
        &control,
        control_identity,
    )
    .expect("funded lane control");
    let root = File::open(&lane_root).unwrap();
    let registration = writer.registration();
    let generation = pins.begin_write(registration.clone()).unwrap();
    let mut mirror = Mirror::create(
        &mut pins,
        (&generation, &registration),
        &root,
        OsStr::new("source"),
    )
    .unwrap();
    let bytes = fs::read(command).unwrap();
    let snapshot = source(&bytes);
    mirror.prepare(&generation, &snapshot).unwrap();
    let mount_intent = MountIntent::plan(&lane_root).unwrap();
    pins.expect_source(
        &generation,
        &registration,
        SourceIntent {
            manifest: snapshot.manifest().digest(),
            policy: [12; 32],
            logical_root: LOGICAL.into(),
        },
    )
    .unwrap();
    let mut publication = mirror
        .publish(
            &mut pins,
            (&generation, &registration),
            &mount_intent,
            Path::new(LOGICAL),
            [12; 32],
            CAP,
        )
        .expect("publish protected source through FUSE");
    assert!(
        publication.retire(&mut pins).is_err(),
        "the live writer owns the publication"
    );
    let mut keyed_inputs = f.inputs.clone();
    keyed_inputs.insert(Input {
        path: ".".into(),
        kind: InputKind::WorkingDirectory,
    });
    let environment = BTreeMap::from([
        ("FAST_GATE_TEST_VALUE".into(), "bound".into()),
        ("LC_ALL".into(), "C".into()),
        ("TZ".into(), "UTC0".into()),
    ]);
    let machine =
        DeclaredFacts::capture("fast-gate-fixture", &environment, Some(writer.memory())).unwrap();
    let mut context = context("input");
    context.environment = &environment;
    context.fast_gate_binary = Sha256::digest(fs::read(&helper).unwrap()).into();
    let evaluated_at = SystemTime::now() + Duration::from_secs(3);
    verify_command(
        &f,
        &mut writer,
        &publication.claim(&pins, &registration).unwrap(),
        &first,
        &keyed_inputs,
        &recipe(&context, &helper, &argv(), &machine),
        evaluated_at,
    );
    let duplex_id = RunId::new(&duplex.run_id).unwrap();
    let held_id = RunId::new(&held.run_id).unwrap();
    let meta_id = RunId::new(&metadata.run_id).unwrap();
    let changed_id = RunId::new(&changed_machine.run_id).unwrap();
    let trace_id = RunId::new(&wrong_trace.run_id).unwrap();
    let argv_id = RunId::new(&argv_binding.run_id).unwrap();
    pins.publish(
        &generation,
        &registration,
        [
            second_id, duplex_id, held_id, meta_id, changed_id, trace_id, argv_id,
        ],
    )
    .unwrap();
    let mut reader = reserve(&queue, &f, &second);
    let reader_id = reader.registration();
    pins.start_reader(&generation, reader_id.clone()).unwrap();
    let with_listing = keyed_inputs
        .iter()
        .cloned()
        .chain([Input {
            path: "assets".into(),
            kind: InputKind::Directory,
        }])
        .collect();
    let list_args = [
        "assets".into(),
        "list".into(),
        "directory".into(),
        "entries".into(),
    ];
    verify_command(
        &f,
        &mut reader,
        &publication.claim(&pins, &reader_id).unwrap(),
        &second,
        &with_listing,
        &recipe(&context, &helper, &list_args, &machine),
        evaluated_at + Duration::from_secs(60),
    );
    assert!(!f.home.path(fast_gate_home::Area::Store).exists());
    drop(reader);
    pins.reader_retired(&generation, &reader_id).unwrap();
    let mut reader = reserve(&queue, &f, &metadata);
    let reader_id = reader.registration();
    pins.start_reader(&generation, reader_id.clone()).unwrap();
    let inputs = keyed_inputs
        .iter()
        .cloned()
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
        &metadata,
        &inputs,
        &recipe(
            &context,
            &helper,
            &["input".into(), "statx".into(), "check-only".into()],
            &machine,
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
        &recipe(&context, &helper, &argv(), &machine),
    );
    drop(reader);
    pins.reader_retired(&generation, &reader_id).unwrap();
    let mut reader = reserve(&queue, &f, &held);
    let reader_id = reader.registration();
    pins.start_reader(&generation, reader_id.clone()).unwrap();
    deny_stalled_authorization(
        &mut reader,
        &publication.claim(&pins, &reader_id).unwrap(),
        &recipe(&context, &helper, &argv(), &machine),
    );
    drop(reader);
    pins.reader_retired(&generation, &reader_id).unwrap();
    let mut reader = reserve(&queue, &f, &changed_machine);
    let reader_id = reader.registration();
    pins.start_reader(&generation, reader_id.clone()).unwrap();
    let wrong_machine = DeclaredFacts::capture("fast-gate-fixture", &environment, Some(1)).unwrap();
    assert_eq!(machine.digest(), wrong_machine.digest());
    deny_wrong_machine(
        &mut reader,
        &publication.claim(&pins, &reader_id).unwrap(),
        &recipe(&context, &helper, &argv(), &wrong_machine),
    );
    drop(reader);
    pins.reader_retired(&generation, &reader_id).unwrap();
    let mut reader = reserve(&queue, &f, &wrong_trace);
    let reader_id = reader.registration();
    pins.start_reader(&generation, reader_id.clone()).unwrap();
    deny_replaced_trace(
        &mut reader,
        &publication.claim(&pins, &reader_id).unwrap(),
        &recipe(&context, &helper, &argv(), &machine),
    );
    drop(reader);
    pins.reader_retired(&generation, &reader_id).unwrap();
    let mut reader = reserve(&queue, &f, &argv_binding);
    let reader_id = reader.registration();
    pins.start_reader(&generation, reader_id.clone()).unwrap();
    verify_literal_argv(
        &mut reader,
        &publication.claim(&pins, &reader_id).unwrap(),
        &argv_binding,
        &keyed_inputs,
        &recipe(&context, &helper, &argv(), &machine),
        &f.cache(),
    );
    drop(reader);
    pins.reader_retired(&generation, &reader_id).unwrap();
    pins.begin_retirement(&generation).unwrap();
    publication
        .retire(&mut pins)
        .expect("unmount after the last pinned use");
    assert!(!mount_intent.path().exists());
    assert!(pins.finish_retirement(&generation).is_err());
    mirror.evict(&mut pins, &generation).unwrap();
    pins.finish_retirement(&generation).unwrap();
}

fn fixture_path(name: &str) -> PathBuf {
    std::env::var_os(name)
        .map(PathBuf::from)
        .unwrap_or_else(|| panic!("missing {name}"))
}

fn reserve(queue: &Queue, f: &Fixture, run: &RunIdentity) -> Lease {
    queue
        .admit(request(run, f.dir.path()), Wait::No, &mut |_| {})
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
        (
            "assets/listed".into(),
            Source::File {
                bytes: b"listable",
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
    machine: &'a DeclaredFacts,
) -> CommandRecipe<'a> {
    CommandRecipe {
        context,
        helper,
        program: Path::new("command"),
        args,
        machine: Some(machine),
        native_policy: None,
        mount_policy: None,
        checkout: None,
        path_arguments: &[],
    }
}

fn argv() -> [OsString; 2] {
    ["input".into(), "check-environment".into()]
}

fn verify_command(
    f: &Fixture,
    lease: &mut Lease,
    grant: &SourceGrant<'_>,
    run: &RunIdentity,
    inputs: &BTreeSet<Input>,
    recipe: &CommandRecipe<'_>,
    now: SystemTime,
) {
    let source = LaneSource::from_grant(grant, CAP, Instant::now() + Duration::from_secs(20))
        .expect("registered read-only source");
    let cache = f.cache();
    let foreign = Cache::open(&f.home, &ProjectId::explicit("another-project").unwrap()).unwrap();
    let wrong_store = source
        .prepare_command(run, recipe, inputs, &foreign, now)
        .err()
        .unwrap();
    assert!(wrong_store.0.contains("another cache project"));
    let prepare = || {
        source
            .prepare_command(run, recipe, inputs, &cache, now)
            .expect("prepare key")
    };
    assert!(matches!(
        prepare().lookup(now, true).unwrap(),
        Lookup::Miss(reason) if reason.contains("unbound ambient")
    ));
    assert!(
        matches!(prepare().authorize_hit(now, |_| Ok(())).unwrap(), Lookup::Miss(reason) if reason.contains("unbound ambient"))
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let other = identity(&format!("{}-unrelated", run.run_id));
    let mut unrelated = reserve(&f.queue(), f, &other);
    let why = prepare().execute(&mut unrelated, deadline).unwrap_err();
    assert!(why.0.contains("another queue lease"), "{why:?}");
    reject_wrong_target(&source, lease, run, recipe, inputs, &cache);
    let old_trace_name = f.dir.path().join("trace-pipe");
    fs::write(&old_trace_name, b"foreign entry").unwrap();
    let why = prepare().execute(lease, deadline).unwrap_err();
    assert_eq!(fs::read(old_trace_name).unwrap(), b"foreign entry");
    assert!(why.0.contains("unbound ambient"), "{why:?}");
    println!(
        "{} retired with a complete trace and without cache credit",
        run.run_id
    );
}

fn verify_literal_argv(
    lease: &mut Lease,
    grant: &SourceGrant<'_>,
    run: &RunIdentity,
    inputs: &BTreeSet<Input>,
    original: &CommandRecipe<'_>,
    cache: &Cache,
) {
    let absolute = "/physical-cache-fixture/input";
    let arguments = [absolute.into(), absolute.into()];
    let recipe = CommandRecipe {
        args: &arguments,
        checkout: Some(Path::new("/physical-cache-fixture")),
        path_arguments: &[0],
        ..*original
    };
    let deadline = Instant::now() + Duration::from_secs(20);
    let source = LaneSource::from_grant(grant, CAP, deadline).unwrap();
    let error = source
        .prepare_command(
            run,
            &recipe,
            inputs,
            cache,
            SystemTime::now() + Duration::from_secs(3),
        )
        .unwrap()
        .execute(lease, deadline)
        .unwrap_err();
    // The static payload passed only after it read the mapped path and matched the literal.
    assert!(error.0.contains("unbound ambient"), "{error:?}");
}

fn reject_wrong_target(
    source: &LaneSource<'_>,
    lease: &mut Lease,
    run: &RunIdentity,
    command: &CommandRecipe<'_>,
    inputs: &BTreeSet<Input>,
    cache: &Cache,
) {
    let wrong = RunIdentity {
        target: "other-target".into(),
        ..run.clone()
    };
    let context = Context {
        unit: &wrong.target,
        ..*command.context
    };
    let command = CommandRecipe {
        context: &context,
        ..*command
    };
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
        .execute(lease, Instant::now() + Duration::from_secs(5))
        .unwrap_err();
    assert!(why.0.contains("another queue target"), "{why:?}");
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
        .execute(lease, Instant::now() + Duration::from_secs(15))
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
    let mut launch = pending(grant, recipe, None, Duration::from_secs(15));
    let (_other, duplex) = UnixStream::pair().unwrap();
    let started = start_fixture(
        grant,
        lease,
        &mut launch,
        Stdio::from(OwnedFd::from(duplex)),
        Stdio::null(),
    );
    let proof = grant.authorize_launch(launch);
    let finished = started.wait().unwrap();
    assert!(proof.is_err(), "a duplex descriptor must fail before READY");
    assert!(matches!(finished.ended, Ended::Exited(status) if !status.success()));
}

fn deny_wrong_machine(lease: &mut Lease, grant: &SourceGrant<'_>, recipe: &CommandRecipe<'_>) {
    let mut launch = pending(grant, recipe, None, Duration::from_secs(15));
    let started = start_fixture(grant, lease, &mut launch, Stdio::null(), Stdio::null());
    let proof = launch.authorize(|_| {
        panic!("differing machine facts must stop authorization before the root check")
    });
    let why = proof.err().expect("the entered memory limit differs");
    assert!(why.to_string().contains("entered machine facts"), "{why:?}");
    assert!(matches!(started.wait().unwrap().ended, Ended::Exited(status) if !status.success()));
}

fn start_fixture(
    grant: &SourceGrant<'_>,
    lease: &mut Lease,
    launch: &mut Pending,
    stdout: Stdio,
    stderr: Stdio,
) -> Box<fast_gate_queue::Started> {
    let stdin = launch.take_stdin().unwrap();
    let Launch::Started(started) = grant
        .launch_before(
            lease,
            launch.argv(),
            |cmd| {
                cmd.stdin(stdin).stdout(stdout).stderr(stderr);
            },
            launch.cutoff(),
        )
        .unwrap()
    else {
        panic!("the fixture never launched")
    };
    started
}

fn pending(
    grant: &SourceGrant<'_>,
    recipe: &CommandRecipe<'_>,
    trace_output: Option<BorrowedFd<'_>>,
    budget: Duration,
) -> Pending {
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
            machine: recipe.machine,
            trace_output,
        },
        &[],
        MonotonicDeadline::after(budget).unwrap(),
    )
    .unwrap()
}

fn deny_replaced_trace(lease: &mut Lease, grant: &SourceGrant<'_>, recipe: &CommandRecipe<'_>) {
    let (_input, expected) = std::io::pipe().unwrap();
    let (_replacement_input, replacement) = std::io::pipe().unwrap();
    let mut launch = pending(
        grant,
        recipe,
        Some(expected.as_fd()),
        Duration::from_secs(15),
    );
    let started = start_fixture(
        grant,
        lease,
        &mut launch,
        Stdio::null(),
        Stdio::from(replacement),
    );
    let proof =
        launch.authorize(|_| panic!("a different inherited trace writer must stop before READY"));
    assert!(proof.is_err());
    assert!(matches!(started.wait().unwrap().ended, Ended::Exited(status) if !status.success()));
}

fn deny_stalled_authorization(
    lease: &mut Lease,
    grant: &SourceGrant<'_>,
    recipe: &CommandRecipe<'_>,
) {
    let mut launch = pending(grant, recipe, None, Duration::from_secs(3));
    let started = start_fixture(grant, lease, &mut launch, Stdio::null(), Stdio::null());
    let (release, held) = std::sync::mpsc::sync_channel(1);
    let mut ready = false;
    let deadline = launch.cutoff().advisory(|| {}).unwrap();
    let proof = launch.authorize(|root| {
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
