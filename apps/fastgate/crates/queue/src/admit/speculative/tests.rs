use super::*;
use crate::launch::{Interrupt, Launch, StartWait};
use crate::machine::Machine;
use crate::{Ask, Cap, Lease, Limits, Priority, Probe, Wait};
use fastgate_config::amount::Amount;
use std::ffi::OsString;
use std::os::unix::fs::DirBuilderExt;
use std::time::Duration;

const DISPATCH: &str = "speculative-test-launcher";

#[test]
fn subprocess() {
    let args: Vec<_> = std::env::args_os().collect();
    if let Some(at) = args.iter().position(|arg| arg == DISPATCH) {
        std::process::exit(crate::launch::launcher(&args[at + 1..]));
    }
}

#[test]
fn absent_service_keeps_foreground_entry_read_only() {
    let (_root, queue) = fixture();
    let _foreground = queue.enter_foreground().unwrap();
    assert!(!queue.speculative_idle().unwrap());
    assert!(!queue.store.shared_root().join("speculative.lock").exists());
}

#[test]
fn an_initialized_service_does_not_make_foreground_entry_read_ordinary_launches() {
    let (root, queue) = fixture();
    queue.prepare_speculative().unwrap();
    let request = request(root.path(), "foreground", Class::Suite);
    let lease = queue.admit(request, Wait::No, &mut |_| {}).unwrap();
    let path = lease.store().launch_path(lease.run());
    let saved = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"unfinished ordinary launch").unwrap();
    let entered = queue.enter_foreground();
    std::fs::write(path, saved).unwrap();
    assert!(
        entered.is_ok(),
        "the ordinary launch is irrelevant to speculative retirement"
    );
}

#[test]
fn a_foreground_coordinator_prevents_a_grant_before_it_queues() {
    let (root, queue) = fixture();
    queue.prepare_speculative().unwrap();
    assert!(queue.speculative_idle().unwrap());
    let foreground = queue.enter_foreground().unwrap();
    assert!(!queue.speculative_idle().unwrap());
    let optional = request(root.path(), "optional", Class::Speculative);
    let blocked = queue
        .admit(optional.clone(), Wait::No, &mut |_| {})
        .unwrap_err();
    assert_eq!(blocked.code.id, code::WOULD_WAIT.id);
    drop(foreground);
    let lease = queue.admit(optional, Wait::No, &mut |_| {}).unwrap();
    assert!(lease.is_speculative());
}

#[test]
fn the_service_cannot_admit_work_below_its_usable_machine_floor() {
    let (root, mut queue) = fixture();
    queue.probe = Probe::Fixed(Machine::fixed(7, 64 << 30, 64 << 30));
    queue.prepare_speculative().unwrap();
    assert!(!queue.speculative_supported().unwrap());
    let optional = request(root.path(), "optional", Class::Speculative);
    let fault = queue.admit(optional, Wait::No, &mut |_| {}).unwrap_err();
    assert_eq!(fault.code.id, code::SPECULATION_UNAVAILABLE.id);
    assert_eq!(fault.exit_code(), 3);
    assert!(fault.cause.contains("the host has 7 threads"), "{fault}");
    assert!(
        queue
            .store
            .clone()
            .routed()
            .unwrap()
            .scan()
            .unwrap()
            .tickets
            .is_empty()
    );
}

#[test]
fn the_service_explains_the_configured_budget_ceiling() {
    let (root, mut queue) = fixture();
    queue.limits.reserve_cpu = Amount::Count(9);
    queue.prepare_speculative().unwrap();
    let optional = request(root.path(), "optional", Class::Speculative);
    let fault = queue.check_postsubmit_capacity(&optional).unwrap_err();
    assert_eq!(fault.code.id, code::SPECULATION_UNAVAILABLE.id);
    assert!(
        fault
            .cause
            .contains("the configured queue budget leaves 7 threads"),
        "{fault}"
    );
}

#[test]
fn postsubmit_checks_explicit_project_and_checkout_caps_instead_of_the_ask() {
    let (root, queue) = fixture();
    let mut request = request(root.path(), "optional", Class::Speculative);
    queue.check_postsubmit_capacity(&request).unwrap();
    request.cap.threads_percent = Some(25);
    let fault = queue.check_postsubmit_capacity(&request).unwrap_err();
    assert_eq!(fault.code.id, code::SPECULATION_UNAVAILABLE.id);
    assert!(fault.cause.contains("allows at most 4 threads"), "{fault}");
    request.cap.threads_percent = Some(50);
    request.checkout_cap.memory = Some(15 << 30);
    let fault = queue.check_postsubmit_capacity(&request).unwrap_err();
    assert_eq!(fault.code.id, code::SPECULATION_UNAVAILABLE.id);
    assert!(fault.cause.contains("allows at most 15.0 GiB"), "{fault}");
    request.checkout_cap.memory = Some(16 << 30);
    queue.check_postsubmit_capacity(&request).unwrap();
}

#[test]
fn the_service_explains_when_user_scopes_are_disabled() {
    let (root, mut queue) = fixture();
    queue.scopes = false;
    queue.prepare_speculative().unwrap();
    let optional = request(root.path(), "optional", Class::Speculative);
    let fault = queue.admit(optional, Wait::No, &mut |_| {}).unwrap_err();
    assert_eq!(fault.code.id, code::SPECULATION_UNAVAILABLE.id);
    assert!(
        fault.cause.contains("user systemd scopes are disabled"),
        "{fault}"
    );
}

#[test]
fn the_service_explains_an_enclosing_memory_ceiling() {
    let (root, mut queue) = fixture();
    std::fs::write(root.path().join("memory.max"), (15_u64 << 30).to_string()).unwrap();
    queue.cgroups.push(root.path().to_owned());
    queue.prepare_speculative().unwrap();
    let optional = request(root.path(), "optional", Class::Speculative);
    let fault = queue.admit(optional, Wait::No, &mut |_| {}).unwrap_err();
    assert_eq!(fault.code.id, code::SPECULATION_UNAVAILABLE.id);
    assert!(
        fault.cause.contains("memory.max limits memory to 15.0 GiB"),
        "{fault}"
    );
}

#[test]
fn a_foreground_grant_revokes_an_unlaunched_speculative_registration() {
    let (root, queue) = fixture();
    queue.prepare_speculative().unwrap();
    let optional = request(root.path(), "optional", Class::Speculative);
    let mut lease = queue.admit(optional, Wait::No, &mut |_| {}).unwrap();
    let id = lease.registration();
    let saved = lease
        .store()
        .read_lease(&lease.store().lease_path(&id.run))
        .unwrap()
        .unwrap();
    assert!(
        saved
            .ticket
            .needs
            .iter()
            .any(|need| need == crate::model::SPECULATIVE_GRANT)
    );
    assert_eq!(
        queue
            .publish_speculative(&id, || panic!("unlaunched grant"))
            .unwrap(),
        None::<()>
    );
    let foreground = request(root.path(), "foreground", Class::Suite);
    let granted = foreground_queue(&queue)
        .admit(foreground, Wait::No, &mut |_| {})
        .unwrap();
    assert!(!granted.is_speculative());
    assert!(lease.store().cancelled(&id).unwrap());
    assert!(lease.foreground_preempted().unwrap());
    let mut other_registration = id.clone();
    other_registration.seq += 1;
    assert!(
        !lease
            .store()
            .foreground_preempted(&other_registration)
            .unwrap()
    );
    assert!(matches!(
        lease.launch(&["/bin/true".into()], |_| {}).unwrap(),
        Launch::Cancelled
    ));
}

#[test]
fn a_foreground_grant_recognizes_a_speculative_launch_retired_before_attachment() {
    let (root, queue) = fixture();
    queue.prepare_speculative().unwrap();
    let optional = request(root.path(), "optional", Class::Speculative);
    let lease = queue.admit(optional, Wait::No, &mut |_| {}).unwrap();
    let id = lease.registration();
    let store = lease.store();
    let ack = end_without_attachment(store, &id);
    assert!(!lease.foreground_preempted().unwrap());

    let slice = crate::scope::Slice::for_run(&id.run);
    let lock = store.admission().unwrap();
    store
        .claim_monitor(
            &lock,
            &id,
            &ack,
            &slice,
            crate::scope::SliceOwnership::submitting(&ack),
        )
        .unwrap();
    assert!(!retire::revoked(store, &id).unwrap());
    store.confirm_monitor(&lock, &ack).unwrap();
    drop(lock);

    let foreground = request(root.path(), "foreground", Class::Suite);
    let granted = foreground_queue(&queue)
        .admit(foreground, Wait::No, &mut |_| {})
        .expect("the exact unstarted cancellation has already retired");
    assert!(!granted.is_speculative());
    assert!(!lease.foreground_preempted().unwrap());
}

#[test]
fn queued_speculation_distinguishes_foreground_preemption_from_manual_cancel() {
    use crate::admit::WaitFor;
    for (foreground, expected) in [
        (true, code::FOREGROUND_PREEMPTED.id),
        (false, code::CANCELLED.id),
    ] {
        let (root, queue) = fixture();
        queue.prepare_speculative().unwrap();
        let request = request(root.path(), "waiting", Class::Speculative);
        let run = request.run.clone();
        let wait = WaitFor::Run(Wait::No, None, &code::ADMISSION_EXPIRED);
        let mut pending = queue
            .publish(request, None, wait, Default::default())
            .unwrap();
        if foreground {
            let _foreground = queue.enter_foreground().unwrap();
        } else {
            queue.store.cancel(&run).unwrap();
        }
        let Err(why) = queue.attempt(&mut pending, wait) else {
            panic!("the cancelled waiter must not receive a grant");
        };
        assert_eq!(why.code.id, expected, "{why}");
    }
}

fn end_without_attachment(store: &Store, id: &Registration) -> String {
    let guard = store.admission().unwrap();
    let ack = format!("{}+fixture.ack", id.run);
    let mut launch = store.registered_launch(id).unwrap();
    launch.stage = Stage::Launching;
    launch.ack = Some(ack.clone());
    store.write_launch(&guard, &id.run, &launch).unwrap();
    store.mark_cancel(&id.run, Some(id.seq)).unwrap();
    store.finish_unstarted(&guard, id, &ack).unwrap();
    ack
}

#[test]
fn a_live_speculative_tree_retires_before_foreground_and_stops_holding_a_build_lock() {
    let (root, mut queue) = fixture();
    queue.launcher = Some(helper());
    queue.prepare_speculative().unwrap();
    let optional = request(root.path(), "optional", Class::Speculative);
    let mut lease = queue.admit(optional, Wait::No, &mut |_| {}).unwrap();
    let id = lease.registration();
    let cleanup = Cleanup {
        queue: &queue,
        id: &id,
    };
    let lock = root.path().join("build-lock");
    let ready = root.path().join("ready");
    let started = start_optional(&mut lease, root.path(), &lock, &ready);
    let pin = payload(&ready);
    assert!(matches!(
        FileLock::try_exclusive(std::fs::File::open(&lock).unwrap()),
        Err(std::fs::TryLockError::WouldBlock)
    ));
    assert_eq!(
        queue.publish_speculative(&id, || Ok(123)).unwrap(),
        Some(123)
    );
    let began = Instant::now();
    let foreground = request(root.path(), "foreground", Class::Suite);
    let _foreground = foreground_queue(&queue)
        .admit(foreground, Wait::No, &mut |_| {})
        .unwrap();
    eprintln!(
        "exact speculative retirement and foreground admission: {:?}",
        began.elapsed()
    );
    assert!(machine::procs::exited_within(&pin, Duration::ZERO).unwrap());
    let lock = std::fs::File::open(lock).unwrap();
    let _taken = FileLock::try_exclusive(lock).expect("the foreground inherits no Cargo lock wait");
    assert_eq!(
        queue
            .publish_speculative(&id, || panic!("revoked grant"))
            .unwrap(),
        None::<()>
    );
    let finished = started
        .wait()
        .expect("a preempted run settles as cancelled");
    assert!(
        matches!(finished.ended, crate::Ended::Cancelled(_)),
        "{finished:?}"
    );
    drop(cleanup);
}

#[test]
fn a_local_interrupt_reaches_the_live_payload_when_admission_cannot_cancel_it() {
    let (root, mut queue) = fixture();
    queue.launcher = Some(helper());
    queue.prepare_speculative().unwrap();
    let optional = request(root.path(), "optional", Class::Speculative);
    let mut lease = queue.admit(optional, Wait::No, &mut |_| {}).unwrap();
    let id = lease.registration();
    let cleanup = Cleanup {
        queue: &queue,
        id: &id,
    };
    let ready = root.path().join("ready");
    let started = start_optional(
        &mut lease,
        root.path(),
        &root.path().join("build-lock"),
        &ready,
    );
    let pin = payload(&ready);
    let blocked = lease.store().admission().unwrap();
    assert!(queue.stop_speculative(&id).is_err());
    let stop = Interrupt::manual();
    stop.request();
    let (stopped, outcome) = std::thread::scope(|scope| {
        let wait = scope.spawn(|| started.wait_observed(&stop, |_| {}));
        let stopped = machine::procs::exited_within(&pin, Duration::from_secs(1)).unwrap();
        drop(blocked);
        (stopped, wait.join().unwrap())
    });
    assert!(
        stopped,
        "the verified payload must stop without queue admission"
    );
    assert!(matches!(outcome.unwrap().ended, crate::Ended::Cancelled(_)));
    drop(cleanup);
}

fn start_optional(
    lease: &mut Lease,
    root: &Path,
    lock: &Path,
    ready: &Path,
) -> Box<crate::launch::Started> {
    let argv = [
        "/bin/sh",
        "-ec",
        r#"trap '' TERM; exec 9> "$1"; /usr/bin/flock -nx 9; printf '%s\n' "$$" > "$2"; exec /bin/sleep 60"#,
        "speculative-fixture",
    ]
    .map(OsString::from)
    .into_iter()
    .chain([lock.as_os_str().to_owned(), ready.as_os_str().to_owned()])
    .collect::<Vec<_>>();
    let wait = StartWait::For(Duration::from_secs(10));
    let launch = lease.launch_with_memory_wait(&argv, wait, |cmd| {
        cmd.env(crate::store::PRIVATE_QUEUE_ENV, root);
    });
    let Launch::Started(started) = launch.unwrap() else {
        panic!("the optional payload did not start");
    };
    started
}

fn fixture() -> (tempfile::TempDir, Queue) {
    let runtime = std::env::var_os("FG_TEST_RUNTIME").expect("fixture runtime");
    std::fs::create_dir_all(&runtime).unwrap();
    let root = tempfile::tempdir_in(runtime).unwrap();
    let private = root.path().join("fastgate");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&private)
        .unwrap();
    let mut limits = Limits::from_config(&Default::default()).unwrap();
    limits.reserve_cpu = Amount::Count(0);
    limits.disk_floor = Amount::Count(0);
    limits.edit_lane = 0;
    let mut queue = Queue::new(Store::at(&private.join("queue")).unwrap(), limits);
    queue.probe = Probe::Fixed(Machine::fixed(16, 64 << 30, 64 << 30));
    queue.cgroups.clear();
    (root, queue)
}

fn foreground_queue(queue: &Queue) -> Queue {
    // Each foreground CLI opens the active format at startup.
    let mut reader = queue.clone();
    reader.store = reader.store.routed().unwrap();
    reader
}

fn request(root: &Path, name: &str, class: Class) -> Request {
    let dir = root.file_name().unwrap().to_string_lossy();
    Request {
        run: RunId::new(&format!("{name}-{}", dir.trim_start_matches('.'))).unwrap(),
        project: "fixture".into(),
        worktree: root.to_owned(),
        target: "fixture".into(),
        class,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory: 256 << 20,
            temp: None,
            slots: Default::default(),
            locks: Default::default(),
            alone: false,
        },
        cap: Cap::default(),
        expected_ms: None,
        checkout_cap: Cap::default(),
    }
}

fn helper() -> Vec<OsString> {
    [std::env::current_exe().unwrap().into_os_string()]
        .into_iter()
        .chain(
            [
                "--exact",
                "admit::speculative::tests::subprocess",
                "--quiet",
                "--test-threads=1",
                "--",
                DISPATCH,
            ]
            .map(OsString::from),
        )
        .collect()
}

fn payload(ready: &Path) -> rustix::fd::OwnedFd {
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        let text = std::fs::read_to_string(ready).unwrap_or_default();
        if let Some(pid) = text.strip_suffix('\n').and_then(|pid| pid.parse().ok()) {
            return machine::procs::pin(pid).unwrap();
        }
        assert!(Instant::now() < until, "the payload did not open its lock");
        std::thread::sleep(Duration::from_millis(5));
    }
}

struct Cleanup<'a> {
    queue: &'a Queue,
    id: &'a Registration,
}

impl Drop for Cleanup<'_> {
    fn drop(&mut self) {
        let _ = self.queue.stop_speculative(self.id);
    }
}
