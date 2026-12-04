use super::*;
use std::os::unix::process::CommandExt;

#[test]
fn a_capture_cap_before_or_after_exec_is_a_timeout() {
    let limit = Duration::from_millis(100);
    for termination in [
        drain::Termination::StartupCap,
        drain::Termination::WorkloadCap,
    ] {
        let result = complete_within_limit(termination, limit);
        assert!(
            matches!(result, Err(Failed::Timeout(actual)) if actual == limit),
            "{result:?}"
        );
    }
}

#[test]
fn an_older_manager_leaves_no_runner_slice_or_claim() {
    const FIXTURE: &str = "FG_TEST_MANAGER_WITHOUT_CGROUP_ID";
    if let Some(root) = std::env::var_os(FIXTURE) {
        assert_refusal(Path::new(&root));
        return;
    }

    let fixture = tempfile::tempdir().expect("older user manager fixture");
    let root = fixture.path();
    std::fs::write(root.join("bus"), "").expect("reachable manager");
    write_client(
        root,
        "systemctl",
        r#"test "$*" = '--user show -p ControlGroupId -- -.slice' || exit 1
printf 'probe\n' >> "$FG_TEST_MANAGER_WITHOUT_CGROUP_ID/probes"
# An older manager has no ControlGroupId property in the reply.
exit 0"#,
    );
    write_client(
        root,
        "busctl",
        r#"case "$*" in
  *StartTransientUnit*)
    printf 'accepted\n' >> "$FG_TEST_MANAGER_WITHOUT_CGROUP_ID/submissions" ;;
  *) exit 1 ;;
esac"#,
    );

    let test = std::env::current_exe().expect("current test executable");
    let mut fixture = Command::new(test);
    fixture
        .args([
            "--exact",
            "process::capture::tests::an_older_manager_leaves_no_runner_slice_or_claim",
        ])
        .env("PATH", root)
        .env("XDG_RUNTIME_DIR", root)
        .env(FIXTURE, root);
    let out = leased_output(&mut fixture).expect("run the fixture with its own manager clients");
    assert!(!root.join("submissions").exists(), "zero slice submissions");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    let probes = std::fs::read_to_string(root.join("probes")).expect("capability probes");
    assert_eq!(probes.lines().count(), 6, "probe once per guarded attempt");
}

/// Runs a fixture child under the shared child lease, because a fallback capture in a concurrent
/// test owns every child of this process and may reap or kill one it did not start.
fn leased_output(command: &mut Command) -> std::io::Result<std::process::Output> {
    tree::with_parallel_children(|| command.output()).map_err(std::io::Error::other)?
}

fn write_client(root: &Path, name: &str, script: &str) {
    use std::os::unix::fs::PermissionsExt;

    let path = root.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).expect("fake manager client");
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).expect("executable");
}

fn assert_refusal(root: &Path) {
    let dir = root.join("scratch");
    std::fs::create_dir(&dir).expect("private scratch root");
    for attempt in 0..2 {
        let id = format!("old-manager-{}-{attempt}", std::process::id());
        let scratch = Scratch::for_test(&dir, &id);
        let required = scope::RunSlice::start(&id, None, |claim| {
            scratch.record_slice(claim).map_err(|d| d.cause)
        });
        assert!(
            matches!(
                required,
                Err(scope::StartFailure::Unsubmitted(why)) if why.contains("systemd 251 or newer")
            ),
            "required guard must refuse before submission"
        );
        assert!(
            !scratch.path().join("scope").exists(),
            "no required-guard claim"
        );

        let leased = guarded_slice(&id, &scratch, Placement::Leased(Some(root)));
        assert!(
            matches!(leased, Err(Failed::Start(why)) if why.contains("systemd 251 or newer")),
            "a capture with an enclosing slice must use it or refuse"
        );
        assert_no_swap_fallback(&id, &scratch, Placement::Independent);
        assert_no_swap_fallback(&id, &scratch, Placement::Leased(None));
        assert!(!scratch.path().join("scope").exists(), "no capture claim");
        drop(scratch);
        assert!(!dir.join(id).exists(), "no retained scratch");
    }
}

fn assert_no_swap_fallback(id: &str, scratch: &Scratch, placement: Placement<'_>) {
    let fallback = guarded_slice(id, scratch, placement);
    match guard::verify_no_swap() {
        Ok(_) => assert!(
            matches!(fallback, Ok(None)),
            "capture uses the no-swap fallback"
        ),
        Err(expected) => assert!(
            matches!(fallback, Err(Failed::Start(why)) if why == expected.cause),
            "capture refuses when no swap cannot be proved"
        ),
    }
}

#[test]
fn a_direct_capture_timeout_leaves_an_unrelated_group_member_alive() {
    const ROOT: &str = "FG_TEST_DIRECT_CAPTURE_GROUP";
    const TEST: &str =
        "process::capture::tests::a_direct_capture_timeout_leaves_an_unrelated_group_member_alive";
    if let Some(root) = std::env::var_os(ROOT) {
        return time_out_direct_capture(Path::new(&root));
    }
    let fixture = tempfile::tempdir().expect("capture fixture");
    tree::with_parallel_children(|| {
        let worker = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST, "--nocapture"])
            .env(ROOT, fixture.path())
            .stdout(Stdio::piped())
            .spawn()
            .expect("capture worker");
        let leader = wait_for_pid(&fixture.path().join("leader"));
        let descendant = wait_for_pid(&fixture.path().join("descendant"));
        let mut unrelated = Command::new("sleep")
            .arg("30")
            .process_group(leader)
            .spawn()
            .expect("fixture sibling in the producer's group");
        let output = worker.wait_with_output().unwrap();
        let survived = unrelated.try_wait().unwrap().is_none();
        let _ = crate::client::signal_child(&unrelated, rustix::process::Signal::KILL);
        let _ = unrelated.wait();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stdout)
        );
        assert!(survived, "the unrelated fixture sibling must survive");
        assert!(!Path::new("/proc").join(descendant.to_string()).exists());
    })
    .unwrap();
}

fn time_out_direct_capture(root: &Path) {
    let session = Session::in_lease_tree(|_| Ok(())).unwrap();
    let mut command = Command::new("sh");
    command.current_dir(root).args([
        "-c",
        "sleep 30 & printf '%s\\n' \"$!\" > descendant; printf '%s\\n' \"$$\" > leader; wait",
    ]);
    let result = session.run(&command, false, Vec::new(), Duration::from_secs(4), 4096);
    assert!(matches!(result, Err(Failed::Timeout(_))), "{result:?}");
}

fn wait_for_pid(path: &Path) -> i32 {
    let mut pid = None;
    assert!(
        scope::wait(Duration::from_secs(7), || {
            pid = std::fs::read_to_string(path)
                .ok()
                .and_then(|s| s.trim().parse().ok());
            pid.is_some()
        }),
        "missing pid from {}",
        path.display()
    );
    pid.unwrap()
}

#[test]
fn a_compiler_is_retired_before_its_report_is_decoded() {
    let proof = CompilerProof::new(Return::Confirmed);
    let result = capture_compiler(&proof, r#"printf '\377'"#);
    assert!(matches!(result, Err(Failed::Incomplete(_))), "{result:?}");
    assert!(proof.retired.load(Ordering::Relaxed));
}

#[test]
fn a_finished_compiler_keeps_its_report_if_returning_the_loan_fails() {
    let proof = CompilerProof::new(Return::Refused);
    let result = capture_compiler(&proof, "printf evidence").expect("complete report");
    assert_eq!(result.code, Some(0));
    assert_eq!(result.stdout, "evidence");
    let warnings = lock(&proof.warnings);
    assert_eq!(warnings.len(), 1);
    assert!(
        warnings[0].contains("may stay charged until the lease ends"),
        "{warnings:?}"
    );
}

enum Return {
    Confirmed,
    Refused,
}

struct CompilerProof {
    return_result: Return,
    retired: std::sync::atomic::AtomicBool,
    warnings: Mutex<Vec<String>>,
}

impl CompilerProof {
    fn new(return_result: Return) -> Self {
        Self {
            return_result,
            retired: std::sync::atomic::AtomicBool::new(false),
            warnings: Mutex::default(),
        }
    }
}

impl CompilerCpu for CompilerProof {
    fn reserve(&self, _: Producer, _: Instant) -> fastgate_diag::Result<Reservation> {
        Ok(Reservation::Funded)
    }

    fn handoff(
        &self,
        _: Producer,
        _: Reservation,
        deadline: Instant,
        check: WorkCheck<'_>,
        open: &mut dyn FnMut(u32) -> fastgate_diag::Result<()>,
    ) -> fastgate_diag::Result<()> {
        check(owned::WorkPhase::Handoff, Some(deadline), &mut || open(4))
    }

    fn retired(&self, proof: RetiredProducer, _: Instant) -> fastgate_diag::Result<()> {
        let (pid, start) = proof.producer().identity();
        assert_ne!(
            tree::group_start(pid as i32).unwrap(),
            Some((pid as i32, start))
        );
        self.retired.store(true, Ordering::Relaxed);
        match self.return_result {
            Return::Confirmed => Ok(()),
            Return::Refused => {
                Err(Diagnostic::error(&codes::queue::COMMAND_NOT_RUN, "admission is busy").into())
            }
        }
    }

    fn warn(&self, cause: String) {
        lock(&self.warnings).push(cause);
    }
}

fn capture_compiler(proof: &CompilerProof, script: &str) -> Result<Output, Failed> {
    let session = Session::new().unwrap();
    let script = format!(
        "test \"$1\" = --checkers && test \"$2\" = 4 && test \"$GOMAXPROCS\" = 4 || exit 9\n{script}"
    );
    let mut command = Command::new("sh");
    command
        .args(["-c", &script, "compiler-fixture", "--checkers", "1"])
        .env("GOMAXPROCS", "1");
    let check = |_, _, open: &mut dyn FnMut() -> fastgate_diag::Result<()>| open();
    session.run_compiler(
        &command,
        Duration::from_secs(15),
        4096.into(),
        &check,
        proof,
        5,
    )
}
