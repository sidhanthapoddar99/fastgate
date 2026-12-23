use super::*;
use crate::isolation::poll::wait;
use crate::isolation::systemd::client::Capture;
use fastgate_fake_systemd::{Answer, FakeSystemd, Rule};
use std::io;
use std::process::{Command, Stdio};

fn run_slice(id: &str) -> RunSlice {
    let name = name::slice_unit(None, &name::component('r', id));
    RunSlice {
        dir: PathBuf::from("/sys/fs/cgroup/x").join(&name),
        claim: SliceClaim::new(&name, id).expect("claim"),
        bind_scope: None,
        pin: None,
        name,
    }
}

#[test]
fn a_target_slice_nests_in_the_runs_and_each_scope_has_its_own_unit() {
    let run = run_slice("20261129-0830-ab");
    let s = run.target(3);
    assert_eq!(s.name.len() - run.name.len(), 13);
    assert!(s.dir.ends_with(Path::new(&run.name).join(&s.name)));
    assert_eq!(s.logical, "20261129-0830-ab/3");
    let words = s
        .prefix(Path::new("/m"), &[], Environment::default())
        .expect("prefix");
    let want = format!("/x/{}/{}", run.name, s.name);
    assert_eq!(words.last(), Some(&want));
    let (a, b) = (s.next_scope(), s.next_scope());
    assert_ne!(a, b, "two scopes never share a unit name");
    let own = a.strip_suffix(".scope").expect("a scope unit");
    assert!(name::is_component(own, 'w'), "{a}");
}

#[test]
fn a_producer_that_ended_before_its_scope_is_refused_at_once() {
    let slice = run_slice("20261213-1500-ab").target(0);
    let mut refused = Command::new("false").spawn().expect("a child that ends");
    // Ended for certain, so no unit is asked for, whose name another run of this test would meet.
    while !ended(refused.id()) {
        std::thread::sleep(Duration::from_millis(1));
    }
    let began = Instant::now();
    let why = slice
        .start_scope(refused.id(), Instant::now() + PLACEMENT)
        .expect_err("it never had a scope");
    assert!(began.elapsed() < PLACEMENT, "{why}");
    assert!(why.contains("ended before it entered a scope"), "{why}");
    refused.wait().expect("reaped");
}

#[test]
fn a_deep_capture_refuses_by_logical_name_before_recording_or_submitting() {
    let manager = Path::new("/sys/fs/cgroup/user-manager");
    let mut dir = manager.to_path_buf();
    let mut unit = None;
    for index in 0..19 {
        let next = name::slice_unit(unit.as_deref(), &name::component('q', &index.to_string()));
        dir.push(&next);
        unit = Some(next);
        if index == 17 {
            let ready = RunSlice::prepared(
                "tool_last_level",
                Some(&dir),
                || Ok(manager.to_path_buf()),
                |_| Ok(()),
            )
            .expect("the nineteenth level fits");
            assert_eq!(ready.name.len(), 252);
            assert!(ready.claim.description().ends_with(" tool_last_level"));
            let fault = ready
                .target(0)
                .prefix(Path::new("/m"), &[], Environment::default())
                .unwrap_err();
            assert!(fault.contains("tool_last_level/0") && fault.contains("255"));
        }
    }
    let outcome = RunSlice::prepared(
        "tool_too_deep",
        Some(&dir),
        || Ok(manager.to_path_buf()),
        |_| panic!("an invalid unit must not record any ownership"),
    );
    assert!(matches!(
        outcome,
        Err(StartFailure::Unsubmitted(why)) if why.contains("tool_too_deep") && why.contains("255")
    ));
}

/// The slice of a target of run `fixture` in `lease`, in the run's own slice or directly there.
fn target_dir(lease: &Path, own: bool, suffix: &str) -> PathBuf {
    let run = name::slice_unit(Some("lease.slice"), &name::component('r', "fixture"));
    if own {
        return lease.join(&run).join(target_unit(&run, suffix));
    }
    lease.join(home::target_in_lease("lease.slice", "fixture", suffix))
}

#[test]
fn a_leased_composite_target_reports_the_highest_peak_of_its_parts() {
    for own in [true, false] {
        let dir = tempfile::tempdir().expect("fixture");
        let lease = dir.path().join("lease.slice");
        for (suffix, peak) in [("1p0", "30"), ("1p1", "50"), ("2p0", "90")] {
            let path = target_dir(&lease, own, suffix);
            std::fs::create_dir_all(&path).expect("part slice");
            std::fs::write(path.join("memory.peak"), peak).expect("peak");
        }
        let peak = |parts| leased_target_peak(&lease, "fixture", 1, parts);
        assert_eq!((peak(2), peak(0)), (Some(50), None), "own slice: {own}");
        let other = leased_target_peak(&lease, "another", 1, 2);
        assert_eq!(other, None, "another run's target is not this one's");
    }
}

/// Runs the check as a child's scope does, with `root` for the cgroup root and `want` for the
/// target's slice, then `echo ran`.
fn check(root: &Path, want: &str, marker: &Path) -> std::process::Output {
    start_with_ack(
        Command::new("bash")
            .args([
                "-c",
                &check_script(&[], Default::default()).expect("check"),
                "fastgate-guard",
            ])
            .arg(marker)
            .arg(root)
            .args([want, "echo", "ran"]),
    )
}

fn start_with_ack(command: &mut Command) -> std::process::Output {
    use std::io::Write;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("sh runs");
    let _ = child.stdin.take().expect("pipe").write_all(b"start\n");
    child.wait_with_output().expect("sh ended")
}

fn own_cgroup() -> String {
    std::fs::read_to_string("/proc/self/cgroup")
        .expect("cgroup")
        .lines()
        .find_map(|l| l.strip_prefix("0::"))
        .expect("a v2 line")
        .to_owned()
}

/// This process's cgroup, and where the swap limit of the one above it goes under `root`.
fn swap_limit(root: &Path) -> (String, PathBuf) {
    let own = own_cgroup();
    let above = Path::new(&own).parent().expect("a parent");
    let folder = root.join(above.strip_prefix("/").expect("absolute"));
    std::fs::create_dir_all(&folder).expect("mkdir");
    (own, folder.join("memory.swap.max"))
}

/// The exit of a child that refused to start its work, because it could not see itself under its
/// slice with swap off.
const REFUSED_EXIT: i32 = 125;

#[test]
fn a_child_starts_its_command_only_under_its_slice_with_swap_off() {
    let dir = tempfile::tempdir().expect("temp");
    let (want, limit) = swap_limit(dir.path());
    let marker = dir.path().join("m");
    for (value, starts) in [(Some("0\n"), true), (Some("max\n"), false), (None, false)] {
        let _ = std::fs::remove_file(&limit);
        if let Some(v) = value {
            std::fs::write(&limit, v).expect("write");
        }
        let _ = std::fs::remove_file(&marker);
        let out = check(dir.path(), &want, &marker);
        let ran = String::from_utf8_lossy(&out.stdout).contains("ran");
        assert_eq!(ran, starts, "{value:?}: {out:?}");
        assert_eq!(marker.exists(), starts, "{value:?}");
        if !starts {
            assert_eq!(out.status.code(), Some(REFUSED_EXIT), "{value:?}");
        }
    }
    std::fs::write(&limit, "0\n").expect("write");
    let _ = std::fs::remove_file(&marker);
    let elsewhere = check(dir.path(), "/not/this/one", &marker);
    assert_eq!(elsewhere.status.code(), Some(REFUSED_EXIT), "{elsewhere:?}");
    assert!(
        !marker.exists(),
        "a child outside its slice never starts its command"
    );
}

#[test]
fn the_check_sets_the_targets_settings_only_after_it_and_for_the_command_alone() {
    let dir = tempfile::tempdir().expect("temp");
    let (want, limit) = swap_limit(dir.path());
    std::fs::write(&limit, "0\n").expect("write");
    let marker = dir.path().join("m");
    let env = [
        ("SHOWN".to_owned(), "a b\n$c 'd'".to_owned()),
        ("EMPTY".to_owned(), String::new()),
        ("n".to_owned(), "0".to_owned()),
        ("m".to_owned(), "a-target-value".to_owned()),
    ];
    let names: Vec<&str> = env.iter().map(|(name, _)| name.as_str()).collect();
    let out = start_with_ack(
        Command::new("bash")
            .args([
                "-c",
                &check_script(&names, Default::default()).expect("check"),
                "fastgate-guard",
            ])
            .arg(&marker)
            .arg(dir.path())
            .arg(&want)
            .args([
                "sh",
                "-c",
                "printf '%s|%s|%s' \"$SHOWN\" \"${EMPTY-unset}\" \"${FASTGATE_GUARD_V_0-gone}\"",
            ])
            .envs(guard_env(&env)),
    );
    assert!(
        marker.is_file(),
        "the target could not change the marker path"
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "a b\n$c 'd'||gone",
        "{out:?}"
    );
}

#[test]
fn a_login_session_can_start_a_swap_off_slice_through_the_real_user_bus() {
    if std::env::var("FASTGATE_GUARD").as_deref() == Ok("off") {
        return;
    }
    let uid = manager::account().expect("the user");
    let root = Path::new(CGROUP_ROOT);
    let session = format!("0::/user.slice/user-{uid}.slice/session-123.scope");
    let dir = manager::find_manager(root, Some(&session), uid).expect("real sibling manager");
    let name = format!("fastgate_login_probe_{}.slice", std::process::id());
    let claim = SliceClaim::new(&name, &name).expect("claim");
    start_transient(&claim, None, client::default_deadline())
        .expect("real StartTransientUnit call");
    let slice = RunSlice {
        dir: dir.join(&name),
        name,
        claim,
        bind_scope: None,
        pin: None,
    };
    let confirmed = slice.confirm(client::default_deadline());
    slice.stop().expect("stop slice");
    confirmed.expect("the kernel applied the transient slice's swap limit");
}

#[test]
fn a_missing_manager_leaves_no_pending_slice_record() {
    let dir = tempfile::tempdir().expect("scratch");
    let record = dir.path().join("scope");
    let failed = RunSlice::prepared(
        "fixture",
        None,
        || Err("the user manager is unavailable".into()),
        |claim| std::fs::write(&record, claim.name()).map_err(|e| e.to_string()),
    );
    assert!(matches!(failed, Err(StartFailure::Unsubmitted(why)) if why.contains("manager")));
    assert!(
        !record.exists(),
        "an unsubmitted start left an ownership record"
    );
}

#[test]
fn a_slice_start_without_an_answer_releases_startup_at_the_deadline() {
    const CHILD: &str = "FG_TEST_SILENT_SLICE_START";
    if std::env::var_os(CHILD).is_some() {
        let claim = SliceClaim::new("fixture.slice", "fixture").expect("claim");
        let end = Instant::now() + Duration::from_millis(100);
        let error = start::start_transient(&claim, None, end).expect_err("no answer came");
        let StartFailure::Uncertain(why) = error else {
            panic!("a submitted request may have created its slice");
        };
        assert!(why.contains("deadline elapsed"), "{why}");
        return;
    }
    let bus = FakeSystemd::start(vec![Rule::any().answer(Answer::Hang)]).expect("fake bus");
    let name = "a_slice_start_without_an_answer_releases_startup_at_the_deadline";
    let output = bus
        .point(&mut crate::rerun::again(module_path!(), name))
        .env(CHILD, "1")
        .output()
        .expect("start a slice through a silent manager");
    crate::rerun::passed(&output, name);
    assert_eq!(bus.calls_to("StartTransientUnit").len(), 1);
}

/// Starts `touch ran` in a scope of a target slice that is made for it, as the child of a test whose
/// manager is a fake, and says how the start went.
fn touch_in_a_scope(folder: &Path, limit: Duration) -> Result<PathBuf, String> {
    use crate::isolation::held;
    let end = client::default_deadline();
    let id = format!("scope-{}", std::process::id());
    let run = RunSlice::start_until(&id, None, end, |_| Ok(())).expect("a run's slice");
    let slice = run.target(0);
    let marker = folder.join("marker");
    let words = startup_prefix(Some(&slice), &marker, &[], Environment::default()).expect("words");
    let mut touch = Command::new("sh");
    touch.args(["-c", "cat /proc/self/cgroup > \"$0\""]);
    touch.arg(folder.join("ran"));
    let mut child =
        held::launch(words, &touch, &[], held::Place::Beside).expect("the startup shell");
    let began = Instant::now();
    let placed = slice.place_until(child.id(), began + limit);
    assert!(began.elapsed() < limit + Duration::from_secs(5));
    if placed.is_ok() {
        let mut gate = child.stdin.take().expect("the gate");
        io::Write::write_all(&mut gate, b"start\n").expect("open the gate");
    } else {
        child.kill().expect("stop the startup shell");
    }
    child.wait().expect("reap the child");
    run.stop().expect("retire the run's slice");
    placed.inspect(|scope| assert_eq!(scope.parent(), Some(slice.dir())))
}

fn is_scope(call: &fastgate_fake_systemd::Call) -> bool {
    call.first.as_deref().is_some_and(|n| n.ends_with(".scope"))
}

const SCOPED: &str = "FG_TEST_SCOPE_START";

/// Runs test `name` again as the child that starts a scope through `bus`.
fn scoped(bus: &FakeSystemd, name: &str, folder: &Path) {
    let output = bus
        .point(&mut crate::rerun::again(module_path!(), name))
        .env(SCOPED, folder)
        .output()
        .expect("run the child");
    crate::rerun::passed(&output, name);
}

#[test]
fn a_command_runs_only_once_one_call_put_it_in_its_scope() {
    if let Some(folder) = std::env::var_os(SCOPED) {
        let folder = PathBuf::from(folder);
        let scope = touch_in_a_scope(&folder, Duration::from_secs(20)).expect("placed");
        let ran = std::fs::read_to_string(folder.join("ran")).expect("the command ran");
        let unit = scope.file_name().and_then(|n| n.to_str()).expect("a unit");
        assert!(ran.trim().ends_with(unit), "{ran} is not in {unit}");
        return;
    }
    let folder = tempfile::tempdir().expect("folder");
    let ran = folder.path().join("ran");
    let held = Rule::on("StartTransientUnit")
        .and(is_scope)
        .before(move |_| {
            std::thread::sleep(Duration::from_millis(300));
            assert!(
                !ran.exists(),
                "the command ran before its scope was asked for"
            );
        });
    let bus = FakeSystemd::start(vec![held]).expect("fake bus");
    let name = "a_command_runs_only_once_one_call_put_it_in_its_scope";
    scoped(&bus, name, folder.path());
    let calls: Vec<_> = bus.calls().into_iter().filter(is_scope).collect();
    assert_eq!(calls.len(), 1, "one call makes the scope: {calls:?}");
    for part in ["\"PIDs\"", "\"Slice\"", "(\"OOMPolicy\", <\"continue\">)"] {
        assert!(calls[0].args.contains(part), "{part}: {}", calls[0].args);
    }
}

#[test]
fn a_scope_that_was_not_made_is_an_error_and_its_command_never_runs() {
    if let Some(folder) = std::env::var_os(SCOPED) {
        let folder = PathBuf::from(folder);
        let limit = Duration::from_secs(2);
        let why = touch_in_a_scope(&folder, limit).expect_err("no scope");
        std::fs::write(folder.join("why"), why).expect("say why");
        return;
    }
    let refusal = || Answer::error("org.freedesktop.DBus.Error.Failed", "fixture refusal");
    for (answer, says) in [
        (refusal(), "fixture refusal"),
        (Answer::Hang, "deadline elapsed"),
        (Answer::Drop, "no answer"),
        // The manager took the call, and the process never arrived.
        (Answer::Path("/job/1".into()), "did not enter"),
    ] {
        let folder = tempfile::tempdir().expect("folder");
        let rule = Rule::on("StartTransientUnit").and(is_scope).answer(answer);
        let bus = FakeSystemd::start(vec![rule]).expect("fake bus");
        let name = "a_scope_that_was_not_made_is_an_error_and_its_command_never_runs";
        scoped(&bus, name, folder.path());
        let why = std::fs::read_to_string(folder.path().join("why")).expect("the reason");
        assert!(why.contains(says), "{why}");
        assert!(
            !folder.path().join("ran").exists(),
            "{says}: the command ran"
        );
    }
}

/// The slice of a target and the scope of its first command share one limit. Here each answer comes
/// within it and both together do not, so the call for the scope is not waited for to its answer.
#[test]
fn a_slow_slice_leaves_its_first_scope_only_the_rest_of_the_limit() {
    if let Some(folder) = std::env::var_os(SCOPED) {
        let limit = Duration::from_secs(4);
        let why = touch_in_a_scope(Path::new(&folder), limit).expect_err("no scope");
        assert!(why.contains("deadline elapsed"), "{why}");
        return;
    }
    let of_target = |call: &fastgate_fake_systemd::Call| {
        let unit = call.first.as_deref().unwrap_or_default();
        let own = unit.rsplit('-').next().unwrap_or_default();
        own.starts_with('t') && own.ends_with(".slice")
    };
    let slice = Rule::on("StartTransientUnit").and(of_target);
    let slice = slice.before(|_| std::thread::sleep(Duration::from_secs(2)));
    let scope = Rule::on("StartTransientUnit").and(is_scope);
    let scope = scope.before(|_| std::thread::sleep(Duration::from_secs(3)));
    let scope = scope.answer(Answer::Path("/job/1".into()));
    let bus = FakeSystemd::start(vec![slice, scope]).expect("fake bus");
    let folder = tempfile::tempdir().expect("folder");
    let name = "a_slow_slice_leaves_its_first_scope_only_the_rest_of_the_limit";
    scoped(&bus, name, folder.path());
    let asked = bus.calls().into_iter().filter(is_scope).count();
    assert_eq!(asked, 1, "the slice was made, and the scope was asked for");
}

fn pending_runner(root: &Path, id: &str) -> RunSlice {
    let scratch = crate::scratch::Scratch::for_test(root, id);
    let slice = RunSlice::prepared(id, None, manager::manager_dir, |claim| {
        scratch.record_slice(claim).map_err(|d| d.cause)
    })
    .expect("persist a pending runner slice");
    scratch.retain_for_recovery();
    drop(scratch);
    assert!(root.join(id).join("scope").is_file());
    slice
}

struct LiveRunner(RunSlice);

impl LiveRunner {
    fn create(slice: RunSlice) -> Self {
        start_transient(&slice.claim, None, client::default_deadline())
            .expect("manager accepted the test slice");
        let mut owned = Self(slice);
        let (pin, identity) = owned
            .0
            .confirm(client::default_deadline())
            .expect("the test slice became active");
        owned.0.claim.bind(identity);
        owned.0.pin = Some(Arc::new(pin));
        owned
    }
}

impl Drop for LiveRunner {
    fn drop(&mut self) {
        let _ = self.0.stop();
    }
}

fn sweep_runner_claims(root: &Path) {
    drop(crate::scratch::Scratch::for_test(root, "sweep-fixture"));
}

fn fixture_name(root: &Path) -> String {
    format!(
        "claim-test-{}-{}",
        std::process::id(),
        root.file_name().expect("fixture name").to_string_lossy()
    )
}

fn counter_cutoff() -> fastgate_base::deadline::MonotonicDeadline {
    fastgate_base::deadline::MonotonicDeadline::after(Duration::from_secs(2))
        .expect("counter cutoff")
}

#[test]
fn a_removed_owned_cgroup_retires_even_when_its_open_counter_returns_enodev() {
    use std::io::Read;

    let root = tempfile::tempdir().expect("scratch root");
    let owned = LiveRunner::create(pending_runner(root.path(), &fixture_name(root.path())));
    let pin = owned.0.pin.as_ref().expect("verified group");
    let unavailable = || Err::<String, io::Error>(rustix::io::Errno::NODEV.into());
    let error = cgroup::retirement_read(pin, counter_cutoff(), unavailable)
        .expect_err("linked group is unknown");
    assert_eq!(
        error.raw_os_error(),
        Some(rustix::io::Errno::NODEV.raw_os_error())
    );
    let mut count = std::fs::File::open(owned.0.dir.join("pids.current")).expect("live metric");
    owned.0.stop().expect("retire the verified group");
    assert!(cgroup::unlinked(pin).expect("unlink probe"));
    let mut number = String::new();
    {
        let result = cgroup::retirement_read(pin, counter_cutoff(), || {
            let error = count
                .read_to_string(&mut number)
                .expect_err("retired counter");
            assert_eq!(
                error.raw_os_error(),
                Some(rustix::io::Errno::NODEV.raw_os_error())
            );
            Err::<String, _>(error)
        });
        assert!(result.expect("the retired group has no counter").is_none());
    }
    let unverified = run_slice("unverified");
    assert!(unverified.target(0).retired().is_err());
    assert_eq!(owned.0.target(0).retired(), Ok(true));
}

#[test]
fn a_failed_invocation_kill_still_collects_the_empty_invocation() {
    let root = tempfile::tempdir().expect("scratch root");
    let fixture = LiveRunner::create(pending_runner(root.path(), &fixture_name(root.path())));
    let pin = fixture.0.pin.as_ref().expect("verified group");
    let deadline = client::default_deadline();
    let fields = fixture
        .0
        .claim
        .manager_fields(deadline)
        .expect("manager fields");
    let id = client::property(&fields, "InvocationID").expect("bound invocation");
    let events =
        cgroup::retirement_file(pin, "cgroup.events", counter_cutoff()).expect("live cgroup");
    assert!(events.is_some_and(|events| events.lines().any(|line| line == "populated 0")));
    let object = retire_unit::object(id, deadline).expect("invocation-addressed unit");
    assert_eq!(
        super::invocation_path::for_invocation(id).unwrap(),
        object,
        "the direct path must address the activation returned by the manager"
    );
    let submitted = retire_unit::retire_object_with(
        &object,
        deadline,
        &|| false,
        |address, deadline| {
            // Wrong-activation dispatch fails even though this activation can still be collected.
            assert!(
                retire_unit::retire_invocation("f123456789abcdef0123456789abcdef", deadline)
                    .is_err()
            );
            assert!(!cgroup::unlinked(pin).expect("unlink probe"));
            assert_eq!(address, object);
            retire_unit::KillAttempt::Failed("fixture rejected the old activation".into())
        },
        retire_unit::request_stop,
    )
    .expect("Stop still submitted for the verified invocation");
    assert_eq!(
        submitted.kill_error.expect("recorded Kill failure").stage,
        RetirementStage::Kill
    );
    assert!(wait(Duration::from_secs(30), || cgroup::unlinked(pin)
        .expect("unlink probe")));
}

#[test]
fn failed_start_cleanup_does_not_renew_an_expired_start_budget() {
    let root = tempfile::tempdir().expect("scratch root");
    let id = fixture_name(root.path());
    let owned = LiveRunner::create(pending_runner(root.path(), &id));
    let result = owned.0.stop_until(Instant::now());
    assert!(matches!(result, Err(why) if why.contains("deadline elapsed")));
    assert!(owned.0.dir.is_dir(), "the expired start did not call stop");
    assert!(root.path().join(id).join("scope").is_file(), "claim kept");
    owned
        .0
        .stop()
        .expect("later retirement has a separate budget");
}

#[test]
fn a_runner_sweep_without_an_answer_retains_an_absent_claim_and_recovers_the_late_slice() {
    const SWEPT: &str = "FG_TEST_UNANSWERED_SWEEP";
    if let Some(root) = std::env::var_os(SWEPT) {
        return sweep_runner_claims(Path::new(&root));
    }
    let root = tempfile::tempdir().expect("scratch root");
    let root = root.path();
    let id = fixture_name(root);
    let pending = pending_runner(root, &id);
    let lost = Rule::any().answer(Answer::Drop);
    let bus = FakeSystemd::start(vec![lost]).expect("fake bus");
    let name =
        "a_runner_sweep_without_an_answer_retains_an_absent_claim_and_recovers_the_late_slice";
    let output = bus
        .point(&mut crate::rerun::again(module_path!(), name))
        .env(SWEPT, root)
        .output()
        .expect("sweep without an answer");
    crate::rerun::passed(&output, name);
    assert!(
        root.join(&id).join("scope").is_file(),
        "a create can still arrive"
    );
    let owned = LiveRunner::create(pending);
    sweep_runner_claims(root);
    assert!(
        !root.join(&id).exists(),
        "the verified recovery cleans scratch"
    );
    assert!(
        !owned.0.dir.exists(),
        "recovery stopped the claimed late unit"
    );
}

/// A run that was killed sends nothing more, and systemd takes calls in the order they came. So its
/// answer to a later call shows what became of the start: here none was sent, or the slice ended
/// before the run could record it.
#[test]
fn a_sweep_that_systemd_answers_removes_the_claim_of_a_slice_that_is_not_there() {
    for started in [false, true] {
        let root = tempfile::tempdir().expect("scratch root");
        let id = fixture_name(root.path());
        let pending = pending_runner(root.path(), &id);
        if started {
            drop(LiveRunner::create(pending));
        }
        sweep_runner_claims(root.path());
        assert!(!root.path().join(&id).exists(), "started: {started}");
    }
}

#[test]
fn a_runner_create_collision_and_sweep_leave_the_other_unit_intact() {
    use std::os::unix::fs::MetadataExt;

    let root = tempfile::tempdir().expect("scratch root");
    let root = root.path();
    let id = fixture_name(root);
    let pending = pending_runner(root, &id);
    let foreign = LiveRunner::create(RunSlice {
        claim: SliceClaim::new(&pending.name, pending.claim.logical()).expect("another owner"),
        ..pending.clone()
    });
    let inode = || {
        std::fs::metadata(&foreign.0.dir)
            .expect("other unit remains")
            .ino()
    };
    let before = inode();
    assert!(matches!(
        start_transient(&pending.claim, None, client::default_deadline()),
        Err(StartFailure::Uncertain(_))
    ));
    sweep_runner_claims(root);
    assert_eq!(inode(), before, "no replacement or stop of the other unit");
    assert!(
        root.join(&id).join("scope").is_file(),
        "unknown ownership stays a claim"
    );
    foreign
        .0
        .confirm(client::default_deadline())
        .expect("the other unit still owns its cgroup");
}

fn stop_fixture_by_name(original: &RunSlice) {
    let mut stop = manager::user_command("systemctl");
    stop.args(["--user", "stop", "--", &original.name]);
    let (status, _) = client::run(&mut stop, Capture::None, Duration::from_secs(5))
        .expect("stop the original test slice");
    assert!(status.success(), "retire original test slice: {status}");
    assert!(wait(Duration::from_secs(30), || missing(&original.dir)));
}

fn replace_runner(original: &RunSlice) -> LiveRunner {
    // The fixture owns both activations and deliberately reuses their name.
    stop_fixture_by_name(original);
    LiveRunner::create(RunSlice {
        claim: SliceClaim::new(&original.name, original.claim.logical())
            .expect("replacement owner"),
        ..original.clone()
    })
}

struct RunningFixture {
    slice: LiveRunner,
    payload: std::process::Child,
}

impl RunningFixture {
    fn start(slice: LiveRunner) -> Self {
        let unit = slice.0.name.trim_end_matches(".slice");
        let payload = manager::user_command("systemd-run")
            .args(["--user", "--scope", "--quiet"])
            .arg(format!("--unit={unit}_payload.scope"))
            .arg(format!("--slice={}", slice.0.name))
            .args(["--", "sleep", "60"])
            .stderr(Stdio::null())
            .spawn()
            .expect("start the replacement payload");
        let fixture = Self { slice, payload };
        let events = fixture.slice.0.dir.join("cgroup.events");
        assert!(wait(Duration::from_secs(30), || {
            std::fs::read_to_string(&events)
                .is_ok_and(|text| text.lines().any(|line| line == "populated 1"))
        }));
        fixture
    }

    fn assert_survives(mut self) {
        assert!(
            self.slice.0.dir.exists(),
            "the replacement slice was stopped"
        );
        assert!(
            self.payload
                .try_wait()
                .expect("replacement status")
                .is_none(),
            "the replacement payload was signalled"
        );
    }
}

impl Drop for RunningFixture {
    fn drop(&mut self) {
        let _ = self.payload.kill();
        let _ = self.payload.wait();
    }
}

fn replace_at_dispatch(
    original: &RunSlice,
    object: &str,
    group: &OwnedFd,
    deadline: Instant,
    replacement: &mut Option<RunningFixture>,
) -> Result<(), RetirementError> {
    *replacement = Some(RunningFixture::start(replace_runner(original)));
    stop_object(object, group, deadline)
}

#[test]
fn a_verified_stop_retires_its_populated_slice() {
    let root = tempfile::tempdir().expect("scratch root");
    let id = fixture_name(root.path());
    let owned = LiveRunner::create(pending_runner(root.path(), &id));
    let mut fixture = RunningFixture::start(owned);
    fixture.slice.0.stop().expect("retire the owned tree");
    assert!(!fixture.slice.0.dir.exists(), "the original cgroup is gone");
    assert!(!fixture.payload.wait().expect("payload retired").success());
}

#[test]
fn retiring_one_target_invocation_leaves_its_sibling_running() {
    let root = tempfile::tempdir().expect("scratch root");
    let run = LiveRunner::create(pending_runner(root.path(), &fixture_name(root.path())));
    let deadline = client::default_deadline();
    let fixture = |index| {
        let slice = run.0.target(index);
        slice.prepare(deadline).expect("bind target invocation");
        let owned = slice
            .activation
            .get()
            .expect("prepared")
            .as_ref()
            .expect("bound");
        let producer = RunningFixture::start(LiveRunner(owned.clone()));
        (slice, producer)
    };
    let (first, mut producer) = fixture(0);
    let (_, sibling) = fixture(1);
    assert!(first.kill_until(deadline).expect("signal first target"));
    assert!(
        !producer
            .payload
            .wait()
            .expect("reap first producer")
            .success()
    );
    assert!(wait(Duration::from_secs(30), || first.retired() == Ok(true)));
    sibling.assert_survives();
}

#[test]
fn normal_runner_shutdown_leaves_a_replacement_at_the_same_name_intact() {
    let root = tempfile::tempdir().expect("scratch root");
    let id = fixture_name(root.path());
    let owned = LiveRunner::create(pending_runner(root.path(), &id));
    let mut replacement = None;
    owned
        .0
        .stop_with(client::default_deadline(), |object, group, end| {
            let original = owned.0.pin.as_deref().expect("bound pin");
            assert!(std::ptr::eq(group, original), "stop uses the original pin");
            replace_at_dispatch(&owned.0, object, group, end, &mut replacement)
        })
        .expect("the original cgroup retired");
    owned
        .0
        .stop_with(client::default_deadline(), |_, _, _| {
            panic!("an unlinked pin needs no Stop")
        })
        .expect("the original is gone even while the name is in use");
    replacement
        .expect("replaced after observing ownership")
        .assert_survives();
}

#[test]
fn recovering_a_pending_runner_leaves_a_replacement_at_the_same_name_intact() {
    let root = tempfile::tempdir().expect("scratch root");
    let id = fixture_name(root.path());
    let pending = pending_runner(root.path(), &id);
    let owned = LiveRunner::create(pending);
    let record = std::fs::read_to_string(root.path().join(&id).join("scope")).expect("claim");
    let (_, claim) = record.split_once('\n').expect("boot-stamped claim");
    let mut replacement = None;
    let end = client::default_deadline();
    recover_with(&id, claim, end, |object, group, end| {
        replace_at_dispatch(&owned.0, object, group, end, &mut replacement)
    })
    .expect("the original cgroup retired");
    replacement
        .expect("replaced after observing ownership")
        .assert_survives();
}

/// A run that a target's command started has its slice in the target's slice.
#[test]
fn a_run_inside_a_target_is_recovered_whether_it_ended_or_still_runs() {
    let root = tempfile::tempdir().expect("scratch root");
    let outer = LiveRunner::create(pending_runner(root.path(), &fixture_name(root.path())));
    let target = outer.0.target(0);
    target
        .prepare(client::default_deadline())
        .expect("bind the target's slice");
    for running in [false, true] {
        let root = tempfile::tempdir().expect("the inner run's scratch root");
        let id = fixture_name(root.path());
        let scratch = crate::scratch::Scratch::for_test(root.path(), &id);
        let deadline = client::default_deadline();
        let slice = RunSlice::start_until(&id, Some(&target.dir), deadline, |claim| {
            scratch.record_slice(claim).map_err(|d| d.cause)
        })
        .expect("the inner run's slice");
        scratch.retain_for_recovery();
        drop(scratch);
        let payload = running.then(|| RunningFixture::start(LiveRunner(slice.clone())));
        if !running {
            slice.stop().expect("the inner run ended");
        }

        sweep_runner_claims(root.path());
        assert!(!root.path().join(&id).exists(), "running: {running}");
        assert!(!slice.dir.exists(), "running: {running}");
        if let Some(mut fixture) = payload {
            assert!(!fixture.payload.wait().expect("payload retired").success());
        }
    }
}

/// A stop only asks systemd, so the processes can outlive the call that sent it.
#[test]
fn a_target_in_a_lease_stays_listed_until_its_cgroup_is_gone_and_takes_no_work_after_a_stop() {
    let root = tempfile::tempdir().expect("scratch root");
    let outer = LiveRunner::create(pending_runner(root.path(), &fixture_name(root.path())));
    let made = home::Made::default();
    let in_lease = |index| {
        let mut target = outer.0.target(index);
        target.made = Some(made.clone());
        target
            .prepare(client::default_deadline())
            .expect("bind the target's slice");
        target
    };
    let end = client::default_deadline();
    let target = in_lease(0);
    assert_eq!(made.live(end).len(), 1);
    assert!(target.kill_until(end).expect("the stop was sent"));
    assert_eq!(made.listed(), 1, "a stop that was sent proves nothing yet");

    let mut late = Command::new("sleep").arg("60").spawn().expect("a producer");
    let refused = target.place(late.id());
    late.kill().expect("end the late producer");
    late.wait().expect("reap the late producer");
    let why = refused.expect_err("no scope in a stopped slice");
    assert!(why.contains("was stopped already"), "{why}");
    assert_eq!(target.prepare(end).expect_err("no work either"), why);

    assert!(wait(Duration::from_secs(20), || !target.dir.exists()));
    let _second = in_lease(1);
    assert_eq!(
        made.listed(),
        1,
        "the next target drops the one that is gone"
    );
}

#[test]
fn a_pending_claim_cannot_pin_a_replacement_after_the_manager_read() {
    let root = tempfile::tempdir().expect("scratch root");
    let id = fixture_name(root.path());
    let pending = pending_runner(root.path(), &id);
    let owned = LiveRunner::create(pending.clone());
    let reading = pending
        .claim
        .manager_fields(client::default_deadline())
        .expect("the initial cgroup");
    let replacement = replace_runner(&owned.0);
    assert!(matches!(
        pending.claim.pin(&pending.dir, &reading, client::default_deadline()),
        Err(fault) if fault.why.contains("changed before pinning")
    ));
    replacement
        .0
        .confirm(client::default_deadline())
        .expect("the replacement stayed active");
}

#[test]
fn a_legacy_scope_record_needs_proof_of_retirement_and_grants_no_signal_authority() {
    let root = tempfile::tempdir().expect("scratch root");
    let root = root.path();
    let id = fixture_name(root);
    let owned = LiveRunner::create(pending_runner(root, &id));
    let scope = root.join(&id).join("scope");

    // A format-old writer left only the name. Same-boot ownership is unprovable.
    crate::scratch::record(&root.join(&id), "scope", owned.0.name.as_bytes())
        .expect("legacy scope");
    sweep_runner_claims(root);
    assert!(scope.is_file(), "keep the ambiguous legacy record");
    owned
        .0
        .confirm(client::default_deadline())
        .expect("a name alone granted no authority");

    // A different boot proves the original activation is gone, even if its name is reused.
    let old_boot = format!(
        "boot 00000000-0000-0000-0000-000000000000\n{}",
        owned.0.name
    );
    std::fs::write(scope, old_boot).expect("old boot record");
    sweep_runner_claims(root);
    assert!(
        !root.join(&id).exists(),
        "retired legacy scratch is removed"
    );
    owned
        .0
        .confirm(client::default_deadline())
        .expect("an old record cannot stop a current unit");
}

/// Every fact of the cgroup v2 unlink proof, with the link-count shortcut skipped, on real systemd
/// slices: a fixed kernel never reaches the second proof otherwise.
#[test]
fn the_second_unlink_proof_holds_on_real_slices() {
    use crate::isolation::systemd::cgroup::unlink::{
        Events, InParent, Observed, observe_past_links, proves_unlinked,
    };
    use rustix::fs::{Mode, OFlags};
    let facts = |seen: Observed| (seen.cgroup2, seen.below_root, seen.events, seen.in_parent);
    let path_pin = |dir: &Path| {
        rustix::fs::open(
            dir,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("O_PATH pin")
    };
    let root = tempfile::tempdir().expect("scratch root");
    let owned = LiveRunner::create(pending_runner(root.path(), &fixture_name(root.path())));
    let pins = [
        owned
            .0
            .pin
            .as_ref()
            .expect("verified group")
            .try_clone()
            .expect("pin"),
        path_pin(&owned.0.dir),
        std::fs::File::open(&owned.0.dir)
            .expect("O_RDONLY pin")
            .into(),
    ];
    for pin in &pins {
        let live = observe_past_links(pin).expect("live facts");
        assert_eq!(
            facts(live),
            (true, true, Events::Present, InParent::Present)
        );
        assert!(!proves_unlinked(live));
    }

    stop_fixture_by_name(&owned.0);
    for pin in &pins {
        let stopped = observe_past_links(pin).expect("stopped facts");
        assert_eq!(facts(stopped), (true, true, Events::Gone, InParent::Absent));
        assert!(proves_unlinked(stopped));
    }

    let reused = LiveRunner::create(RunSlice {
        claim: SliceClaim::new(&owned.0.name, owned.0.claim.logical()).expect("reuse owner"),
        ..owned.0.clone()
    });
    for pin in &pins {
        let replaced = observe_past_links(pin).expect("replaced facts");
        assert_eq!(
            facts(replaced),
            (true, true, Events::Gone, InParent::Absent)
        );
        assert!(proves_unlinked(replaced));
    }
    let new = observe_past_links(reused.0.pin.as_ref().expect("new pin")).expect("new facts");
    assert_eq!(facts(new), (true, true, Events::Present, InParent::Present));
    assert!(!proves_unlinked(new));
    assert!(!cgroup::unlinked(reused.0.pin.as_ref().expect("new pin")).expect("probe"));
}

#[test]
fn the_cgroup2_root_is_never_proved_unlinked() {
    use crate::isolation::systemd::cgroup::unlink::{Events, observe_past_links, proves_unlinked};
    let root = std::fs::File::open(CGROUP_ROOT)
        .expect("cgroup root")
        .into();
    let seen = observe_past_links(&root).expect("root facts");
    // The root has no cgroup.events, so only the root check keeps it from the second proof.
    assert!(
        seen.cgroup2 && !seen.below_root && seen.events == Events::Gone,
        "{seen:?}"
    );
    assert!(!proves_unlinked(seen));
    assert!(!cgroup::unlinked(&root).expect("probe"));
}

#[test]
fn a_child_is_proved_unlinked_after_its_parent_slice_goes_too() {
    use crate::isolation::systemd::cgroup::unlink::{
        Events, InParent, observe_past_links, proves_unlinked,
    };
    use rustix::fs::{Mode, OFlags};
    let root = tempfile::tempdir().expect("scratch root");
    let run = LiveRunner::create(pending_runner(root.path(), &fixture_name(root.path())));
    let target = run.0.target(0);
    target
        .prepare(client::default_deadline())
        .expect("bind the target slice");
    assert!(target.dir.is_dir(), "the child slice has a cgroup");
    let pins: [OwnedFd; 2] = [
        rustix::fs::open(
            &target.dir,
            OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .expect("O_PATH pin"),
        std::fs::File::open(&target.dir)
            .expect("O_RDONLY pin")
            .into(),
    ];
    run.0.stop().expect("retire the run and its child");
    assert!(
        !target.dir.exists() && !run.0.dir.exists(),
        "both slices are gone"
    );
    for pin in &pins {
        let seen = observe_past_links(pin).expect("facts");
        let facts = (seen.cgroup2, seen.below_root, seen.events, seen.in_parent);
        assert_eq!(facts, (true, true, Events::Gone, InParent::Absent));
        assert!(proves_unlinked(seen));
        assert!(cgroup::unlinked(pin).expect("probe"));
    }
}

#[test]
fn private_native_files_wait_for_the_borrower_allocation_after_owner_death() {
    use crate::scratch::Scratch;
    let active = tempfile::tempdir().unwrap();
    let root = tempfile::tempdir_in("/dev/shm").unwrap();
    let fixture = RunningFixture::start(LiveRunner::create(pending_runner(
        active.path(),
        &fixture_name(active.path()),
    )));
    let run = Scratch::for_test(root.path(), "rust-run");
    let capture = Scratch::for_test(root.path(), "tool_native");
    let private = run.resource(&capture).unwrap().keep();
    // Record the actual payload cgroup, outside both scratch owners.
    let dir = crate::isolation::systemd::cgroup::of_process(fixture.payload.id()).unwrap();
    assert!(dir.starts_with(&fixture.slice.0.dir));
    crate::scratch::record(
        run.path(),
        "native-borrower",
        dir.as_os_str().as_encoded_bytes(),
    )
    .unwrap();
    run.retain_for_recovery();
    capture.retain_for_recovery();
    drop((run, capture));
    for _ in 0..2 {
        sweep_runner_claims(root.path());
        assert!(
            private.exists(),
            "a held native borrower lost its private data"
        );
    }
    drop(fixture);
    sweep_runner_claims(root.path());
    assert!(!private.exists());
}
