use super::{Launch, Stage, StartWait, planned, read_ack};
use crate::machine::procs;
use crate::stalls;
use crate::store::Liveness;
use fastgate_base::deadline::MonotonicDeadline;
use std::ffi::OsString;
use std::path::Path;
use std::time::{Duration, Instant};

const DISPATCH: &str = "held-startup-ack-launcher";

const EXTERNAL: u64 = 64 << 20;

#[test]
fn external_memory_is_carved_once_before_worker_handoff() {
    const ROOT: &str = "FG_TEST_SPLIT_ROOT";
    if let Some(root) = std::env::var_os(ROOT) {
        verify_worker_split(Path::new(&root));
        return;
    }
    let root = tempfile::tempdir().unwrap();
    if !crate::Store::uses_private_fixture() {
        rerun_in_private_queue(root.path());
        return;
    }
    let (store, mut lease) = application(root.path());
    lease.launcher = Some(helper());
    let total = lease.memory();
    assert!(lease.reserve_external_memory(total).is_err());
    assert!(lease.reserve_external_memory(u64::MAX).is_err());
    lease.reserve_external_memory(EXTERNAL).unwrap();
    assert!(lease.reserve_external_memory(1).is_err());
    assert_eq!(lease.runner_memory(), total - EXTERNAL);
    let history = || {
        store
            .workload_history("p", "pool", fastgate_schedule::Class::Suite)
            .unwrap()
    };
    history().record_runner_stop(&lease, false, None).unwrap();
    assert_eq!(history().needs(), Some(total - EXTERNAL));
    assert_eq!(store.scan().unwrap().leases[0].lease.grant.memory, total);
    let worker = [
        std::env::current_exe().unwrap().into_os_string(),
        "--exact".into(),
        SPLIT_CASE.into(),
    ];
    let Launch::Started(started) = lease
        .launch(&worker, |cmd| {
            cmd.env(fastgate_base::env::PRIVATE_QUEUE_ENV, root.path())
                .env(ROOT, root.path());
        })
        .unwrap()
    else {
        panic!("unexpected cancellation")
    };
    let finished = started.wait().unwrap();
    assert!(matches!(finished.ended, super::Ended::Exited(status) if status.success()));
    assert!(root.path().join("verified").exists());
    lease.prove_worker_ended().unwrap();
    assert_eq!(
        lease.services_to_retire().unwrap(),
        ["fixture".into()].into()
    );
    let registration = lease.registration();
    lease.release().unwrap();
    verify_retained_charge(&store, registration);
}

const SPLIT_CASE: &str =
    "launch::tests::startup_ack::external_memory_is_carved_once_before_worker_handoff";

fn rerun_in_private_queue(root: &Path) {
    assert!(
        std::env::var_os(fastgate_base::env::PRIVATE_QUEUE_ENV).is_none(),
        "the test needs private queue support"
    );
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", SPLIT_CASE, "--nocapture"])
        .env(fastgate_base::env::PRIVATE_QUEUE_ENV, root)
        .status()
        .unwrap();
    assert!(status.success());
}

fn application(root: &Path) -> (crate::Store, crate::Lease) {
    let (store, mut explicit, _) = planned(root);
    assert!(explicit.reserve_external_memory(1).is_err());
    explicit.release().unwrap();
    let mut queue = super::fixture_queue(&store);
    queue.scopes = true;
    assert!(queue.enclosing_for_run(false).unwrap().is_none());
    let request = super::fixture_request(root, fastgate_base::RunId::generate(), 1);
    let lease = queue.admit(request, super::Wait::No, &mut |_| {}).unwrap();
    (store, lease)
}

/// Two large handles would pass a count of two. A large and a small one fit.
fn verify_sized_services(lease: &crate::Lease) {
    let size = |handle: &str| handle.rsplit('-').next()?.parse().ok();
    let change = |old, new| lease.change_service_bytes("sized/", 2560, &size, old, new);
    change(None, Some("sized/a-2048")).unwrap();
    assert!(change(None, Some("sized/b-2048")).is_err());
    assert!(change(None, Some("sized/unreadable")).is_err());
    change(None, Some("sized/c-512")).unwrap();
    assert!(change(None, Some("sized/d-1")).is_err());
    change(Some("sized/a-2048"), None).unwrap();
    change(None, Some("sized/b-2048")).unwrap();
    change(Some("sized/b-2048"), None).unwrap();
    change(Some("sized/c-512"), None).unwrap();
}

fn verify_worker_split(root: &Path) {
    let store = crate::Store::at(&root.join("fastgate/queue")).unwrap();
    let mut queue = super::fixture_queue(&store);
    queue.scopes = true;
    let mut lease = queue.enclosing_for_run(true).unwrap().unwrap();
    assert_eq!(lease.external_memory(), EXTERNAL);
    let runner = lease.memory() - EXTERNAL;
    assert_eq!(lease.runner_memory(), runner);
    assert_eq!(
        std::env::var(fastgate_base::env::MEMORY_ENV).unwrap(),
        runner.to_string()
    );
    assert!(lease.reserve_external_memory(1).is_err());
    let dir = lease.enclosing_slice().unwrap().unwrap();
    assert_eq!(
        crate::scope::verify_memory_cap(&dir, runner).unwrap(),
        runner
    );
    lease.verify_capture_scope().unwrap();
    lease.register_service("fixture".into()).unwrap();
    lease
        .change_service("test/", 1, None, Some("test/intent"))
        .unwrap();
    assert!(
        lease
            .change_service("test/", 1, None, Some("test/other"))
            .is_err()
    );
    assert!(
        lease
            .change_service("test/", 1, Some("fixture"), None)
            .is_err()
    );
    lease
        .change_service("test/", 1, Some("test/intent"), Some("test/id"))
        .unwrap();
    assert!(
        lease
            .change_service("test/", 1, Some("test/intent"), None)
            .is_err()
    );
    verify_sized_services(&lease);
    assert!(store.abandoned_services().unwrap().is_empty());
    let services = store.registered_services().unwrap();
    assert!(
        services
            .iter()
            .any(|(owner, keys)| *owner == lease.registration() && keys.contains("test/id"))
    );
    lease
        .change_service("test/", 1, Some("test/id"), None)
        .unwrap();
    assert!(lease.services_to_retire().is_err());
    assert!(lease.prove_worker_ended().is_err());
    std::fs::write(root.join("verified"), "ok").unwrap();
}

#[test]
fn external_memory_needs_an_owned_slice_only_for_a_positive_request() {
    let root = tempfile::tempdir().unwrap();
    let store = crate::Store::at(&root.path().join("queue")).unwrap();
    let mut lease = super::full_width(&store, root.path()).unwrap();
    lease.reserve_external_memory(0).unwrap();
    assert!(lease.reserve_external_memory(1).is_err());
    assert_eq!(lease.runner_memory(), lease.memory());
    assert_eq!(lease.external_memory(), 0);
}

#[test]
fn subprocess() {
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(at) = args.iter().position(|arg| arg == DISPATCH) {
        std::process::exit(crate::launch::launcher(&args[at + 1..]));
    }
}

#[test]
fn a_missing_startup_ack_retires_the_owned_launcher_and_keeps_the_charge() {
    let root = tempfile::tempdir().expect("private store and payload files");
    let (store, mut lease, _) = planned(root.path());
    lease.launcher = Some(helper());
    let wait = StartWait::For(Duration::from_secs(12));
    let ready = root.path().join("ready");
    let retire = root.path().join("retiring");
    let release = root.path().join("release");
    let Launch::Started(started) = lease
        .launch_with_memory_wait(&payload(&ready, &retire, &release), wait, |cmd| {
            cmd.env(fastgate_base::env::PRIVATE_QUEUE_ENV, root.path());
        })
        .expect("authorize the real launcher")
    else {
        panic!("unexpected cancellation");
    };
    let launcher = procs::pin(started.pid()).expect("pin the owned launcher");
    let ack = started.ack.clone();
    let registration = lease.registration();
    let payload_pid = started_payload(&ready);
    let payload = procs::pin(payload_pid).expect("pin the running payload");

    // The launcher keeps the file open, so only the waiter misses it.
    let aside = ack.with_extension("aside");
    std::fs::rename(&ack, &aside).unwrap();
    let fault = started
        .wait()
        .expect_err("a launch without a receipt cannot settle");
    std::fs::rename(&aside, &ack).unwrap();
    assert_eq!(fault.exit_code(), 3);
    assert!(
        fault.cause.contains("did not acknowledge startup in time"),
        "{fault:?}"
    );
    let record = store
        .launch_record(&registration.run)
        .unwrap()
        .expect("the waiter left the registration");
    assert_eq!(record.stage, Stage::Running);
    assert!(ack.is_file(), "uncertain retirement keeps its receipt");

    // An exited launcher could not deliver the payload's trap. Observe retirement while the
    // payload still owns the charge.
    wait_for(&retire);
    lease
        .release()
        .expect("release the starter's own lease lock");
    assert_ne!(
        store.lease_liveness(&store.lease_path(&registration.run)),
        Liveness::Dead
    );
    std::fs::write(&release, b"").unwrap();
    assert!(procs::exited_within(&launcher, Duration::from_secs(30)).unwrap());
    assert!(procs::exited_within(&payload, Duration::from_secs(30)).unwrap());
    let receipt = read_ack(&ack, registration.seq)
        .unwrap()
        .expect("retirement receipt");
    assert!(receipt.interrupted && receipt.end.is_some(), "{receipt:?}");
}

#[test]
fn a_read_of_the_receipt_that_comes_too_late_is_asked_again() {
    let root = tempfile::tempdir().expect("private store");
    let (_store, mut lease, _) = planned(root.path());
    lease.launcher = Some(helper());
    let wait = StartWait::For(Duration::from_secs(12));
    let command = ["/bin/sh", "-c", "exit 7"].map(OsString::from);
    let Launch::Started(started) = lease
        .launch_with_memory_wait(&command, wait, |cmd| {
            cmd.env(fastgate_base::env::PRIVATE_QUEUE_ENV, root.path());
        })
        .expect("authorize the real launcher")
    else {
        panic!("unexpected cancellation");
    };
    // The first read never answers while the run is waited for.
    let (finished, resume) =
        stalls::with(stalls::Point::StartupAckRead, || started.wait().unwrap());
    resume.release();
    let super::Ended::Exited(status) = finished.ended else {
        panic!("the command's own end: {:?}", finished.ended);
    };
    assert_eq!(status.code(), Some(7));
}

/// The limit on the start is the launcher's. A starter that was held up itself, and looks for the
/// first time after that limit, still finds that the command started in time.
#[test]
fn a_first_look_after_the_start_limit_finds_the_command_that_started_in_time() {
    let root = tempfile::tempdir().expect("private store");
    let (_store, mut lease, _) = planned(root.path());
    lease.launcher = Some(helper());
    let release = root.path().join("release");
    let script = "until [ -e \"$0\" ]; do sleep 0.02; done; exit 7";
    let command = ["/bin/sh", "-c", script].map(OsString::from);
    let command = command
        .into_iter()
        .chain([release.clone().into_os_string()]);
    let Launch::Started(mut started) = lease
        .launch(&command.collect::<Vec<_>>(), |cmd| {
            cmd.env(fastgate_base::env::PRIVATE_QUEUE_ENV, root.path());
        })
        .expect("authorize the real launcher")
    else {
        panic!("unexpected cancellation");
    };
    let deadline = Instant::now() + Duration::from_secs(30);
    while started.command_pid().is_none() {
        assert!(Instant::now() < deadline, "the command did not start");
        std::thread::sleep(Duration::from_millis(5));
    }
    started.startup.opening = MonotonicDeadline::after(Duration::ZERO).unwrap();
    // The command ends only once this look has found it.
    started.observe_command(move |_, _| std::fs::write(&release, "").is_ok());
    let super::Ended::Exited(status) = started.wait().unwrap().ended else {
        panic!("the command's own end");
    };
    assert_eq!(status.code(), Some(7));
}

/// The launcher a test starts: this test program, as [`subprocess`].
pub(crate) fn helper() -> Vec<OsString> {
    [std::env::current_exe().unwrap().into_os_string()]
        .into_iter()
        .chain(
            [
                "--exact",
                "launch::tests::startup_ack::subprocess",
                "--quiet",
                "--test-threads=1",
                "--",
                DISPATCH,
            ]
            .map(OsString::from),
        )
        .collect()
}

fn payload(ready: &Path, retiring: &Path, release: &Path) -> Vec<OsString> {
    [
        "/bin/sh",
        "-c",
        r#"trap 'touch "$2"; while [ ! -e "$3" ]; do sleep 0.02; done; exit 0' TERM
printf '%s\n' "$$" > "$1"
sleep 120 & wait"#,
        "hold-until-retirement",
    ]
    .into_iter()
    .map(OsString::from)
    .chain([ready, retiring, release].map(|path| path.as_os_str().to_owned()))
    .collect()
}

pub(crate) fn wait_for(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !path.is_file() {
        assert!(
            Instant::now() < deadline,
            "{} did not arrive",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn started_payload(ready: &Path) -> u32 {
    wait_for(ready);
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let text = std::fs::read_to_string(ready).unwrap();
        if let Ok(pid) = text.trim().parse() {
            return pid;
        }
        assert!(
            Instant::now() < deadline,
            "the payload did not write its PID"
        );
        std::thread::yield_now();
    }
}

#[test]
fn a_dead_worker_with_external_services_stays_charged_across_boots() {
    let root = tempfile::tempdir().unwrap();
    let (store, lease, _) = planned(root.path());
    let registration = lease.registration();
    let mut record = store.registered_launch(&registration).unwrap();
    record.external_services.insert("fixture".into());
    record.boot_id = Some("previous-boot".into());
    std::fs::write(
        store.launch_path(lease.run()),
        serde_json::to_vec(&record).unwrap(),
    )
    .unwrap();
    lease.release().unwrap();
    verify_retained_charge(&store, registration);
}

fn verify_retained_charge(
    store: &crate::Store,
    registration: fastgate_schedule::model::Registration,
) {
    assert!(store.scan().unwrap().registered(&registration).is_some());
    let (owner, handles) = store.abandoned_services().unwrap().pop().unwrap();
    assert_eq!(owner, registration);
    // Even after systemd has released the slice the service still needs its grant.
    assert!(store.scan().unwrap().registered(&registration).is_some());
    let mut other = owner.clone();
    other.seq += 1;
    assert!(store.services_retired(&other, &handles).is_err());
    assert!(store.identify_service(&other, "fixture", "known").is_err());
    store.identify_service(&owner, "fixture", "known").unwrap();
    assert!(store.identify_service(&owner, "fixture", "other").is_err());
    let (_, named) = store.abandoned_services().unwrap().pop().unwrap();
    assert_eq!(named, ["known".into()].into());
    store.services_retired(&owner, &named).unwrap();
    assert!(store.scan().unwrap().registered(&registration).is_none());
}

#[test]
fn external_service_gc_retires_a_dead_starters_empty_slice_in_one_call() {
    let root = tempfile::tempdir().unwrap();
    let (store, lease, slice) = planned(root.path());
    let registration = lease.registration();
    let monitor = super::Monitor::accepted(&slice, "external-gc", lease.memory(), 100);
    let mut record = store.registered_launch(&registration).unwrap();
    record.stage = crate::store::Stage::Running;
    record.slice = Some(slice.name.clone());
    record.slice_dir = Some(slice.dir());
    record.slice_ownership = slice.bind_ownership(&monitor.owner).unwrap();
    record.external_memory = std::num::NonZeroU64::new(EXTERNAL);
    record.external_services.insert("fixture".into());
    store
        .write_launch(&store.admission().unwrap(), lease.run(), &record)
        .unwrap();

    // An empty slice is not abandoned while the starter still holds its lease.
    assert!(store.abandoned_services().unwrap().is_empty());
    assert_eq!(
        store.launch_presence(&record),
        crate::store::Presence::Retiring
    );
    lease.release().unwrap();
    let scan = store.scan().unwrap();
    assert_eq!(scan.retiring, [store.lease_path(&registration.run)]);
    assert!(scan.unattended.is_empty());

    verify_retained_charge(&store, registration);
    assert_eq!(
        store.launch_presence(&record),
        crate::store::Presence::Absent
    );
}

#[test]
fn external_service_receipt_needs_a_completed_flush_before_authorizing_create() {
    let root = tempfile::tempdir().unwrap();
    let (store, lease, _) = planned(root.path());
    let owner = lease.registration();
    let mut record = store.registered_launch(&owner).unwrap();
    record.external_services.insert("test/intent".into());
    let guard = store.admission().unwrap();
    store.write_launch(&guard, lease.run(), &record).unwrap();
    drop(guard);
    lease.release().unwrap();
    let (result, release) = stalls::with(stalls::Point::StageFlush, || {
        store.identify_service(&owner, "test/intent", "test/live")
    });
    release.release();
    assert!(result.is_err());
    let again = crate::Store::at(&root.path().join("fastgate/queue")).unwrap();
    assert!(
        again.abandoned_services().unwrap()[0]
            .1
            .contains("test/intent")
    );
}

#[test]
fn external_service_later_launch_replacement_also_flushes_its_receipts() {
    let root = tempfile::tempdir().unwrap();
    let (store, lease, _) = planned(root.path());
    let owner = lease.registration();
    let mut record = store.registered_launch(&owner).unwrap();
    let guard = store.admission().unwrap();
    record.external_services.insert("test/intent".into());
    store.write_launch(&guard, lease.run(), &record).unwrap();
    record.remaining_threads = Some(1);
    let (result, resume) = stalls::with(stalls::Point::StageFlush, || {
        store.write_launch(&guard, lease.run(), &record)
    });
    resume.release();
    assert!(result.is_err());
    assert!(
        store
            .registered_launch(&owner)
            .unwrap()
            .external_services
            .contains("test/intent")
    );
}
