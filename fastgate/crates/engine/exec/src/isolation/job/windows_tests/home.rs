//! A target's producer home on real Job Objects: a producer is placed in its Job suspended and
//! runs only once the final check releases it, its tree is retired by the kernel's count, and a
//! case's Job nests in its target's.

use super::roles;
use crate::isolation::spec::UnitSpec;
use crate::isolation::{Backend, Unit};
use crate::process::Retire;
use crate::process::owned::WorkPhase;
use crate::producer::{Check, Ending, Exited, Gate, Home, Placement, Producer, Sharing, Spec};
use fastgate_base::process::{Alive, Identity};
use fastgate_diag::{Diagnostic, codes};
use std::io::Read;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn lease() -> Unit {
    let deadline = Instant::now() + Duration::from_secs(10);
    Backend::host()
        .expect("the Job backend")
        .create(None, &UnitSpec::run("home", deadline), &|_| Ok(()))
        .expect("a lease unit")
}

fn words(role: &str, arg: &str) -> (Vec<String>, Vec<(String, String)>) {
    let (program, args) = roles::argv();
    let mut argv = vec![program.to_string_lossy().into_owned()];
    argv.extend(args);
    (argv, roles::env(role, arg))
}

/// The ID a home placed, shared with the check that runs after the placement.
type Placed = Arc<Mutex<Option<u32>>>;

/// Starts `role` in `home` through `check`, noting the ID the home placed in `placed`.
fn start(
    home: &Home,
    role: &str,
    check: Option<&Check<'_>>,
    placed: &Placed,
) -> fastgate_diag::Result<Producer> {
    start_with(home, role, "", false, check, placed)
}

/// Starts `role` with `arg`, with only its named variables when `isolated`.
fn start_with(
    home: &Home,
    role: &str,
    arg: &str,
    isolated: bool,
    check: Option<&Check<'_>>,
    placed: &Placed,
) -> fastgate_diag::Result<Producer> {
    let (argv, mut env) = words(role, arg);
    // A Windows program may need the system folder named to load its libraries.
    if let Some(root) = std::env::var_os("SystemRoot") {
        env.push(("SystemRoot".into(), root.to_string_lossy().into_owned()));
    }
    let cwd = std::env::current_dir().expect("a folder");
    let spec = Spec {
        argv: &argv,
        env,
        unexported: &[],
        removed: &[],
        isolated,
        low: false,
        cwd: &cwd,
        marker: PathBuf::new(),
    };
    let mut note = |pid| {
        *placed.lock().unwrap() = Some(pid);
        Ok(())
    };
    let mut gate = Gate {
        deadline: Some(Instant::now() + Duration::from_secs(30)),
        check,
        placed: &mut note,
    };
    home.start(&spec, &mut gate)
}

fn read_all(stream: Option<Box<dyn Read + Send>>) -> String {
    let mut text = String::new();
    stream
        .expect("a stream")
        .read_to_string(&mut text)
        .expect("read");
    text
}

fn alive(pid: u32) -> bool {
    Identity::of(pid)
        .ok()
        .flatten()
        .is_some_and(|who| who.alive() == Alive::Yes)
}

/// Waits for `producer`'s leader on a thread, giving its ending, or `None` past `limit`.
fn ended_within(producer: Producer, limit: Duration) -> Option<(Ending, Exited)> {
    let (send, receive) = std::sync::mpsc::channel();
    let leader = producer.leader;
    std::thread::spawn(move || {
        let ending = leader.wait_ended();
        let _ = send.send((ending, Exited(leader)));
    });
    let (ending, exited) = receive.recv_timeout(limit).ok()?;
    Some((ending.expect("the exit was read"), exited))
}

#[test]
fn a_producer_sits_suspended_in_its_job_until_the_handoff_releases_it() {
    let lease = lease();
    let home = Home::target(Some(&lease), 0, None, Duration::from_secs(5)).expect("a home");
    assert_eq!(home.placement(), Placement::Suspended);
    let phases = Arc::new(Mutex::new(Vec::new()));
    let placed = Placed::default();
    let (seen, at_handoff) = (Arc::clone(&phases), Arc::clone(&placed));
    let check = move |phase: WorkPhase,
                      _: Option<Instant>,
                      release: &mut dyn FnMut() -> fastgate_diag::Result<()>|
          -> fastgate_diag::Result<()> {
        seen.lock().unwrap().push(phase);
        if phase == WorkPhase::Handoff {
            let pid = at_handoff
                .lock()
                .unwrap()
                .expect("placed before the handoff");
            // A producer let run before its release prints and exits at once, inside this pause.
            std::thread::sleep(Duration::from_millis(500));
            assert!(
                alive(pid),
                "the producer ran before the handoff released it"
            );
        }
        release()
    };
    let mut producer = start(&home, "print", Some(&check), &placed).expect("started");
    let pid = placed.lock().unwrap().expect("placed");
    assert_eq!(producer.id(), pid);
    assert_eq!(
        *phases.lock().unwrap(),
        [WorkPhase::Preflight, WorkPhase::Handoff]
    );
    let out = std::thread::spawn({
        let out = producer.out.take();
        move || read_all(out)
    });
    let err = std::thread::spawn({
        let err = producer.err.take();
        move || read_all(err)
    });
    let (ending, exited) = ended_within(producer, Duration::from_secs(30)).expect("it ended");
    assert_eq!(ending, Ending::Exited(7));
    assert!(out.join().expect("stdout").contains("out-line"));
    assert!(err.join().expect("stderr").contains("err-line"));
    let retired = home.retire(vec![exited], Sharing::Exclusive);
    assert_eq!(retired.retire, Retire::Clean, "{retired:?}");
    assert!(home.sample().peak_bytes.is_some_and(|peak| peak > 0));
    assert!(matches!(home.cpu(), crate::producer::Cpu::Usec(_)));
}

#[test]
fn a_refused_handoff_ends_the_producer_before_it_runs() {
    let lease = lease();
    let home = Home::target(Some(&lease), 0, None, Duration::from_secs(5)).expect("a home");
    let check = |phase: WorkPhase,
                 _: Option<Instant>,
                 _: &mut dyn FnMut() -> fastgate_diag::Result<()>|
     -> fastgate_diag::Result<()> {
        match phase {
            WorkPhase::Preflight => Ok(()),
            WorkPhase::Handoff => {
                Err(Diagnostic::error(&codes::queue::FLOOR_BROKEN, "no room").boxed())
            }
        }
    };
    let placed = Placed::default();
    let refused = start(&home, "sleep", Some(&check), &placed);
    assert!(refused.is_err());
    let pid = placed.lock().unwrap().expect("placed before the refusal");
    assert!(
        !alive(pid),
        "a refused producer is ended before the start returns"
    );
    let retired = home.retire(Vec::new(), Sharing::Exclusive);
    assert_eq!(retired.retire, Retire::Clean, "{retired:?}");
}

#[test]
fn a_member_still_running_after_its_leader_is_killed_not_counted_retired() {
    let lease = lease();
    let home = Home::target(Some(&lease), 0, None, Duration::from_millis(300)).expect("a home");
    let placed = Placed::default();
    let mut producer = start(&home, "orphan", None, &placed).expect("started");
    let sleeper = super::pid_after(producer.out.take().expect("stdout"), "sleeper");
    let sleeper = Identity::of(sleeper)
        .expect("read")
        .expect("the sleeper runs");
    let (_, exited) = ended_within(producer, Duration::from_secs(30)).expect("the leader ended");
    assert_eq!(
        sleeper.alive(),
        Alive::Yes,
        "the sleeper outlives its leader"
    );
    let at = Instant::now();
    let retired = home.retire(vec![exited], Sharing::Exclusive);
    let took = at.elapsed();
    assert_eq!(retired.retire, Retire::Killed, "{retired:?}");
    let parent = placed.lock().unwrap().expect("placed");
    let image = std::env::current_exe().expect("the test binary");
    let image = image.file_name().unwrap().to_string_lossy();
    let note = retired.fault.as_deref().expect("the surviving process");
    assert!(
        note.contains(&format!(
            "{image} (PID {}, parent PID {parent})",
            sleeper.pid
        )),
        "{note}"
    );
    // The Job stops counting a terminated process a moment before the process itself reads as
    // ended, so its end is awaited rather than read once.
    let at_once = sleeper.alive() == Alive::Yes;
    let gone = super::gone_within(&sleeper, Duration::from_secs(5));
    super::measured(
        "home-kill-retire",
        format!("{took:?}; sleeper still read alive at once: {at_once}; gone after {gone:?}"),
    );
    assert!(gone.is_some(), "the kill ended the member the count saw");
}

#[test]
fn a_case_job_nests_in_its_targets_so_the_targets_kill_ends_the_case() {
    let lease = lease();
    let home = Home::target(Some(&lease), 0, None, Duration::from_secs(5)).expect("a home");
    let case = home
        .case(0, Instant::now() + Duration::from_secs(10))
        .expect("a case home");
    let placed = Placed::default();
    let producer = start(&case, "sleep", None, &placed).expect("started");
    home.kill().expect("the target's Job ended");
    let (ending, exited) =
        ended_within(producer, Duration::from_secs(10)).expect("the case ended with its target");
    assert_eq!(ending, Ending::Exited(1));
    assert_eq!(
        case.retire(vec![exited], Sharing::SeparateCase).retire,
        Retire::Clean
    );
    assert_eq!(
        home.retire(Vec::new(), Sharing::Exclusive).retire,
        Retire::Clean
    );
}

#[test]
fn an_isolated_producer_gets_only_its_named_variables() {
    const VAR: &str = "COMPUTERNAME";
    assert!(
        std::env::var_os(VAR).is_some(),
        "a Windows session names its computer"
    );
    let lease = lease();
    let home = Home::target(Some(&lease), 0, None, Duration::from_secs(5)).expect("a home");
    let mut seen = Vec::new();
    for isolated in [false, true] {
        let placed = Placed::default();
        let mut producer =
            start_with(&home, "show-var", VAR, isolated, None, &placed).expect("started");
        let out = read_all(producer.out.take());
        let (_, exited) = ended_within(producer, Duration::from_secs(30)).expect("it ended");
        assert_eq!(
            home.retire(vec![exited], Sharing::Exclusive).retire,
            Retire::Clean
        );
        seen.push(out);
    }
    assert!(seen[0].contains("var-is-set"), "{seen:?}");
    assert!(seen[1].contains("var-is-unset"), "{seen:?}");
}

#[test]
fn a_stop_finds_every_job_the_homes_hold_and_shows_each_one_empty() {
    let lease = lease();
    let home = Home::target(Some(&lease), 0, None, Duration::from_secs(5)).expect("a home");
    let case = home
        .case(0, Instant::now() + Duration::from_secs(10))
        .expect("a case home");
    let placed = Placed::default();
    let producer = start(&case, "sleep", None, &placed).expect("started");
    let (target_job, target_found) = home.held_job().expect("the target's Job");
    let (case_job, case_found) = case.held_job().expect("the case's Job");
    assert!(target_found && case_found, "a stop would miss a home's Job");
    // Only this test's Jobs are ended: a stop of the whole process would end every other test's.
    crate::producer::end_these_jobs(vec![target_job, case_job], Duration::from_secs(5))
        .expect("every Job shown empty");
    let (_, exited) =
        ended_within(producer, Duration::from_secs(10)).expect("the stop ended the case");
    assert_eq!(
        case.retire(vec![exited], Sharing::SeparateCase).retire,
        Retire::Clean
    );
}

#[test]
fn only_a_job_its_maker_sees_empty_gets_a_proof_its_readers_trust() {
    let lease = lease();
    let dir = tempfile::tempdir().expect("a folder");
    let proof = dir.path().join("launch").join("proof");
    // The test runner is outside the lease. A case explicitly places the
    // suspended child in both Jobs, so its target really holds a nested process.
    let target = Home::target(Some(&lease), 0, None, Duration::from_secs(5)).expect("a target");
    let (outer, _) = target.held_job().expect("the target's Job");
    let home = target
        .case(0, Instant::now() + Duration::from_secs(10))
        .expect("a case home");
    let placed = Placed::default();
    let producer = start(&home, "sleep", None, &placed).expect("started");
    assert!(
        outer.note_empty(&proof).is_err(),
        "a Job that holds a nested process is not empty"
    );
    assert!(!proof.exists());
    home.kill().expect("the case's Job ended");
    let (_, exited) = ended_within(producer, Duration::from_secs(10)).expect("it ended");
    assert_eq!(
        home.retire(vec![exited], Sharing::Exclusive).retire,
        Retire::Clean
    );
    outer.note_empty(&proof).expect("the proof is written");
    let me = Identity::this().expect("this process");
    assert!(crate::isolation::job::emptied::read_for(&proof, &me));
}
