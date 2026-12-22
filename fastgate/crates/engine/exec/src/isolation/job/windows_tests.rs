//! The Job backend against a real Windows kernel. Each check that measures something prints one
//! `measured:` line, which a real-machine run collects with `--nocapture`.

mod home;
mod roles;

use super::evidence::{Ended, ViolationWatch};
use super::os::{Asked, Job, OsQuery, probe};
use super::presence::{Deaths, GRACE, Recorded, presence};
use super::query::{JobQuery, Opened};
use super::start::{JobChild, Plan, spawn_in};
use super::{limits, run_job_name};
use crate::capabilities::{CapEvent, Enforcement, Probed, Proof};
use crate::isolation::handle::{Census, Handle, Presence, Retirement};
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::stop::StopReason;
use crate::isolation::{Backend, poll};
use fastgate_base::process::{Alive, Identity};
use std::io::{BufRead, BufReader, Read};
use std::time::{Duration, Instant};

fn nonce() -> String {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("random");
    let mut text = String::new();
    fastgate_base::hex::push(&mut text, bytes);
    text
}

/// Starts `role` with `arg` in `jobs`, suspended.
fn start(jobs: &[&Job], role: &str, arg: &str) -> JobChild {
    let (program, args) = roles::argv();
    let env = roles::env(role, arg);
    let plan = Plan {
        program: &program,
        args: &args,
        env: &env,
        cwd: None,
        shares_output: false,
        low: false,
    };
    spawn_in(jobs, &plan).expect("started in its Jobs")
}

fn read_all(mut pipe: impl Read) -> String {
    let mut text = String::new();
    pipe.read_to_string(&mut text).expect("read");
    text
}

/// How long until `who` is shown gone, or `None` if it outlives `limit`.
fn gone_within(who: &Identity, limit: Duration) -> Option<Duration> {
    let at = Instant::now();
    poll::wait(limit, || who.alive() == Alive::No).then(|| at.elapsed())
}

fn measured(check: &str, what: impl std::fmt::Display) {
    println!("measured: {check}: {what}");
}

#[test]
fn a_tool_is_in_its_job_before_its_first_instruction() {
    let (job, _) = Job::create(None, Asked::default()).expect("a Job");
    let mut child = start(&[&job], "exit", "");
    assert_eq!(job.members().expect("members"), vec![child.identity().pid]);
    assert!(job.contains(child.identity()).expect("read"));
    child.resume().expect("resumed");
    assert_eq!(child.wait().expect("exited"), 0);
    assert!(poll::wait(Duration::from_secs(5), || job
        .active()
        .is_ok_and(|n| n == 0)));
}

/// Whether this process is in a Job is asked of the kernel, so it answers however many processes
/// the Job holds; the pinned binding's process list fails once the list outgrows its first buffer.
#[test]
fn this_process_s_membership_is_read_in_a_job_of_many() {
    let (job, _) = Job::create(None, Asked::default()).expect("a Job");
    let mut sleepers: Vec<JobChild> = (0..24).map(|_| start(&[&job], "sleep", "")).collect();
    for sleeper in &mut sleepers {
        sleeper.resume().expect("resumed");
    }
    let listed = job.members().map(|list| list.len());
    measured("process-list-of-24", format!("{listed:?}"));
    let me = Identity::this().expect("this process");
    assert!(
        !job.contains(&me)
            .expect("this process's membership is read")
    );
    job.terminate().expect("ended");
}

/// A tool that shares this process's output writes straight to it, as a payload a launcher
/// replaces itself with does, so no pipe is left for this process to read.
#[test]
fn a_tool_that_shares_output_writes_to_this_process_s_own() {
    let (job, _) = Job::create(None, Asked::default()).expect("a Job");
    let (program, args) = roles::argv();
    let env = roles::env("print", "");
    let plan = Plan {
        program: &program,
        args: &args,
        env: &env,
        cwd: None,
        shares_output: true,
        low: false,
    };
    let mut child = spawn_in(&[&job], &plan).expect("started in its Job");
    assert!(child.stdout.is_none() && child.stderr.is_none());
    child.resume().expect("resumed");
    assert_eq!(child.wait().expect("exited"), 7);
}

#[test]
fn output_and_exit_code_come_back() {
    let (job, _) = Job::create(None, Asked::default()).expect("a Job");
    let mut child = start(&[&job], "print", "");
    let out = child.stdout.take().expect("stdout");
    let err = child.stderr.take().expect("stderr");
    child.resume().expect("resumed");
    let out = std::thread::spawn(move || read_all(out));
    let err = std::thread::spawn(move || read_all(err));
    assert_eq!(child.wait().expect("exited"), 7);
    assert!(out.join().expect("stdout").contains("out-line"));
    assert!(err.join().expect("stderr").contains("err-line"));
}

/// The text after `word` on the first line of `output` that holds it. A role runs inside its own
/// copy of the test harness, which prints its own lines before and around the role's.
fn after(output: impl Read, word: &str) -> String {
    for line in BufReader::new(output).lines() {
        let line = line.expect("a line");
        if let Some((_, rest)) = line.split_once(word) {
            return rest.trim().to_owned();
        }
    }
    panic!("no {word} in the output");
}

fn pid_after(output: impl Read, word: &str) -> u32 {
    let rest = after(output, word);
    rest.parse()
        .unwrap_or_else(|_| panic!("no ID after {word}: {rest:?}"))
}

#[test]
fn closing_the_only_handle_ends_the_tree_with_its_grandchildren() {
    let (job, _) = Job::create(None, Asked::default()).expect("a Job");
    let mut child = start(&[&job], "spawn-sleeper", "");
    child.resume().expect("resumed");
    let grandchild = pid_after(child.stdout.take().expect("stdout"), "sleeper");
    let grandchild = Identity::of(grandchild).expect("read").expect("running");
    let parent = child.identity().clone();
    let closed = Instant::now();
    drop(job);
    let both = gone_within(&parent, Duration::from_secs(10))
        .zip(gone_within(&grandchild, Duration::from_secs(10)));
    assert!(both.is_some(), "kill-on-close ended the whole tree");
    measured(
        "kill-on-close",
        format!("{:?} until the tree was gone", closed.elapsed()),
    );
}

#[test]
fn a_dead_launchers_run_job_retires_then_reads_absent() {
    let name = run_job_name("r1", &nonce());
    let (program, args) = roles::argv();
    let mut holder = std::process::Command::new(program)
        .args(args)
        .envs(roles::env("holder", &name))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("a holder");
    let sleeper = Identity::of(pid_after(holder.stdout.take().expect("stdout"), "sleeper"))
        .expect("read")
        .expect("running");
    let launcher = Identity::of(holder.id()).expect("read").expect("running");
    let session = OsQuery.session().expect("this session");
    let deaths = Deaths::default();
    let job = Recorded {
        name: &name,
        launcher: &launcher,
        session,
        emptied: false,
    };
    assert_eq!(
        presence(&OsQuery, job, &deaths, Instant::now()),
        Presence::Present
    );
    let killed = Instant::now();
    holder.kill().expect("killed");
    holder.wait().expect("reaped");
    let vanished = poll::wait(Duration::from_secs(10), || {
        matches!(OsQuery.open(&name), Ok(Opened::Unopenable(_)))
    });
    measured(
        "run-job-name-vanished",
        format!("{vanished} after {:?}", killed.elapsed()),
    );
    let ended = gone_within(&sleeper, Duration::from_secs(30));
    measured(
        "run-job-termination",
        format!("{ended:?} after the launcher was killed"),
    );
    assert!(
        ended.is_some_and(|took| took < GRACE),
        "the grace covers termination"
    );
    let absent = poll::wait(GRACE + Duration::from_secs(5), || {
        presence(&OsQuery, job, &deaths, Instant::now()) == Presence::Absent
    });
    assert!(
        absent,
        "a dead launcher's run Job reads absent once its processes are gone"
    );
}

#[test]
fn run_target_and_case_jobs_nest_and_cargo_runs_inside() {
    let (run, _) = Job::create(Some(&run_job_name("r1", &nonce())), Asked::default()).expect("run");
    let (target, _) = Job::create(None, Asked::default()).expect("target");
    let (case, _) = Job::create(None, Asked::default()).expect("case");
    let mut child = start(&[&run, &target, &case], "sleep", "");
    child.resume().expect("resumed");
    let pid = child.identity().pid;
    for (level, job) in [("run", &run), ("target", &target), ("case", &case)] {
        assert!(
            job.members().expect("members").contains(&pid),
            "in the {level} Job"
        );
    }
    case.terminate().expect("case ended");
    assert!(gone_within(child.identity(), Duration::from_secs(10)).is_some());
    assert_eq!(
        run.active().expect("count"),
        0,
        "ending a case Job ends only its tree"
    );

    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "\\Cargo.toml");
    let args = [
        "metadata",
        "--format-version",
        "1",
        "--no-deps",
        "--offline",
        "--manifest-path",
        manifest,
    ]
    .map(str::to_owned);
    let plan = Plan {
        program: std::path::Path::new("cargo"),
        args: &args,
        env: &[],
        cwd: None,
        shares_output: false,
        low: false,
    };
    let (case, _) = Job::create(None, Asked::default()).expect("a second case");
    let mut cargo = spawn_in(&[&run, &target, &case], &plan).expect("cargo started");
    let out = cargo.stdout.take().expect("stdout");
    cargo.resume().expect("resumed");
    let out = std::thread::spawn(move || read_all(out));
    let code = cargo.wait().expect("cargo exited");
    measured("cargo-in-nested-jobs", format!("exit {code}"));
    assert_eq!(code, 0, "cargo makes its own Job inside the case Job");
    assert!(out.join().expect("output").contains("\"packages\""));
}

#[test]
fn a_commit_over_the_cap_is_refused_and_leaves_the_violation_flag_clear() {
    const CAP: u64 = 64 << 20;
    let asked = Asked {
        memory: Some(CAP),
        weight: None,
    };
    let (job, read) = Job::create(None, asked).expect("a capped Job");
    assert_eq!(read.memory, Ok(Some(CAP)));
    let mut watch = ViolationWatch::default();
    watch.note(Instant::now(), job.reached().expect("flags"));
    let began = Instant::now();
    let mut child = start(&[&job], "alloc", &(512u64 << 20).to_string());
    let out = child.stdout.take().expect("stdout");
    child.resume().expect("resumed");
    let out = std::thread::spawn(move || read_all(out));
    let code = child.wait().expect("exited");
    let reached = job.reached().expect("flags");
    watch.note(Instant::now(), reached);
    let words = out.join().expect("output");
    measured(
        "commit-cap",
        format!(
            "exit {code:#x}, refused {}, flag {reached:?}",
            words.contains("refused")
        ),
    );
    assert_eq!(code, 3, "the commit over the cap is refused");
    assert!(words.contains("refused"), "{words}");
    assert_eq!(reached, None, "a refused commit sets no violation flag");
    assert!(matches!(
        watch.shown(began, Instant::now(), Ended::Failed),
        CapEvent::Unknown(_)
    ));
}

/// The peak commit of a capped Job and the exit of `role` with `arg`, run in a case Job nested in
/// it when `nested`, as a run's targets are.
fn capped_peak(cap: u64, role: &str, arg: &str, nested: bool) -> (u64, u32, Option<u64>) {
    let asked = Asked {
        memory: Some(cap),
        weight: None,
    };
    let (run, _) = Job::create(None, asked).expect("a capped Job");
    let (case, _) = Job::create(None, Asked::default()).expect("a case Job");
    let jobs: Vec<&Job> = if nested {
        vec![&run, &case]
    } else {
        vec![&run]
    };
    let mut child = start(&jobs, role, arg);
    let out = child.stdout.take().expect("stdout");
    child.resume().expect("resumed");
    let out = std::thread::spawn(move || read_all(out));
    let code = child.wait().expect("exited");
    let _ = out.join().expect("output");
    let peak = run.peak_commit().expect("the peak");
    (peak, code, run.reached().expect("flags"))
}

/// A commit the cap refuses still counts toward the capped Job's peak, whether it is one large
/// commit, the last of many small ones, or made in a Job nested inside the capped one. So a peak
/// below the cap shows that the cap refused nothing, though the violation flag stays clear.
#[test]
fn a_refused_commit_raises_the_peak_to_the_cap_and_a_commit_under_it_does_not() {
    const CAP: u64 = 64 << 20;
    let big = (512u64 << 20).to_string();
    let cases = [
        ("one large commit", "alloc", big.as_str(), false),
        ("small commits up to the cap", "creep", "", false),
        (
            "a large commit in a nested Job",
            "alloc",
            big.as_str(),
            true,
        ),
        ("small commits in a nested Job", "creep", "", true),
    ];
    for (what, role, arg, nested) in cases {
        let (peak, code, reached) = capped_peak(CAP, role, arg, nested);
        measured(
            "refused-commit-peak",
            format!("{what}: exit {code:#x}, peak {peak} of cap {CAP}, flag {reached:?}"),
        );
        assert_eq!(code, 3, "{what}: the commit over the cap is refused");
        assert!(
            peak >= CAP,
            "{what}: the refused commit is in the peak: {peak}"
        );
    }
    let under = (16u64 << 20).to_string();
    for nested in [false, true] {
        let (peak, code, reached) = capped_peak(CAP, "alloc", &under, nested);
        measured(
            "refused-commit-peak",
            format!(
                "16 MiB, nested {nested}: exit {code:#x}, peak {peak} of cap {CAP}, flag {reached:?}"
            ),
        );
        assert_eq!(code, 0, "a commit under the cap is kept");
        assert!(
            peak < CAP,
            "a commit under the cap leaves the peak under it: {peak}"
        );
    }
}

/// A run's worker reads its run Job by name: clear after a commit under the cap, not after one the
/// cap refused.
#[test]
fn a_run_jobs_cap_is_clear_by_its_name_only_while_it_refused_nothing() {
    const CAP: u64 = 64 << 20;
    let asked = Asked {
        memory: Some(CAP),
        weight: None,
    };
    for (bytes, clear) in [(16u64 << 20, true), (512u64 << 20, false)] {
        let name = run_job_name("cap-clear-test", &format!("{bytes:032x}"));
        let (run, _) = Job::create(Some(&name), asked).expect("a named capped Job");
        let mut child = start(&[&run], "alloc", &bytes.to_string());
        let out = child.stdout.take().expect("stdout");
        child.resume().expect("resumed");
        let out = std::thread::spawn(move || read_all(out));
        let _ = child.wait().expect("exited");
        let _ = out.join().expect("output");
        let read = super::run_job_cap_clear(&name);
        measured("run-job-cap-clear", format!("{bytes} bytes: {read:?}"));
        assert_eq!(read.is_ok(), clear, "{bytes} bytes: {read:?}");
    }
    assert!(super::run_job_cap_clear("Local\\fastgate-missing-0").is_err());
}

#[test]
fn a_tool_creeping_up_to_the_cap_is_refused_and_the_flag_is_measured() {
    const CAP: u64 = 64 << 20;
    let asked = Asked {
        memory: Some(CAP),
        weight: None,
    };
    let (job, _) = Job::create(None, asked).expect("a capped Job");
    let mut child = start(&[&job], "creep", "");
    let out = child.stdout.take().expect("stdout");
    child.resume().expect("resumed");
    let out = std::thread::spawn(move || read_all(out));
    let code = child.wait().expect("exited");
    let reached = job.reached().expect("flags");
    let words = out.join().expect("output");
    let said = words.lines().find(|line| line.contains("refused"));
    measured(
        "commit-cap-creep",
        format!("exit {code:#x}, said {said:?}, flag {reached:?}"),
    );
    assert_eq!(code, 3, "a commit past the cap is refused");
}

/// The Job keeps its tree's peak commit and CPU time after the tree has exited, so a target's
/// peak and CPU are read from its Job exactly, with no sampling.
#[test]
fn a_jobs_peak_commit_and_cpu_time_outlive_its_exited_tree() {
    const BYTES: u64 = 96 << 20;
    let (job, _) = Job::create(None, Asked::default()).expect("a Job");
    let mut child = start(&[&job], "alloc", &BYTES.to_string());
    let out = child.stdout.take().expect("stdout");
    child.resume().expect("resumed");
    let out = std::thread::spawn(move || read_all(out));
    assert_eq!(child.wait().expect("exited"), 0);
    assert!(out.join().expect("output").contains("committed"));
    assert!(poll::wait(Duration::from_secs(5), || job
        .active()
        .is_ok_and(|n| n == 0)));
    let peak = job.peak_commit().expect("the peak");
    let cpu = job.cpu().expect("the CPU time");
    measured(
        "peak-and-cpu",
        format!("peak commit {peak} bytes for {BYTES} committed, CPU {cpu:?}"),
    );
    assert!(peak >= BYTES, "the peak holds the whole commit: {peak}");
    assert!(
        peak < BYTES + (64 << 20),
        "the peak is the tree's, not more: {peak}"
    );
    assert!(cpu > Duration::ZERO, "touching every page used CPU");
}

#[test]
fn a_cpu_weight_is_held_or_refused_and_never_reported_held_unread() {
    let asked = Asked {
        memory: None,
        weight: Some(limits::EDIT_WEIGHT),
    };
    let (_, read) = Job::create(None, asked).expect("a weighted Job");
    match &read.cpu_refused {
        Some(os) => {
            measured("cpu-weight", format!("refused: {os}"));
            assert_eq!(probe().cpu_weight, Probed::Known(Enforcement::Absent));
        }
        None => {
            measured("cpu-weight", format!("read back {:?}", read.weight));
            assert_eq!(read.weight, Ok(Some(limits::EDIT_WEIGHT)));
            assert_eq!(probe().cpu_weight, Probed::Known(Enforcement::Kernel));
        }
    }
    assert_eq!(probe().memory_cap, Probed::Known(Enforcement::Kernel));
}

#[test]
fn a_dead_holders_file_lock_is_released_and_its_lag_is_measured() {
    let dir = tempfile::tempdir().expect("a folder");
    let path = dir.path().join("lease.lock");
    let (program, args) = roles::argv();
    let mut holder = std::process::Command::new(program)
        .args(args)
        .envs(roles::env("lock", path.to_str().expect("text")))
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("a lock holder");
    after(holder.stdout.take().expect("stdout"), "locked");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&path)
        .expect("the lock file");
    assert!(file.try_lock().is_err(), "the holder has it");
    holder.kill().expect("killed");
    holder.wait().expect("reaped");
    let exited = Instant::now();
    let released = poll::wait_until(
        exited + Duration::from_secs(10),
        Duration::from_millis(1),
        || file.try_lock().is_ok(),
    );
    measured(
        "lock-release-lag",
        format!("{released} after {:?}", exited.elapsed()),
    );
    assert!(released, "the OS releases a dead holder's lock");
}

#[test]
fn the_cost_of_one_case_job_and_process_is_measured() {
    const CASES: u32 = 30;
    let began = Instant::now();
    for _ in 0..CASES {
        let (job, _) = Job::create(None, Asked::default()).expect("a case Job");
        let mut child = start(&[&job], "exit", "");
        child.resume().expect("resumed");
        assert_eq!(child.wait().expect("exited"), 0);
    }
    measured(
        "case-start-cost",
        format!("{:?} per case", began.elapsed() / CASES),
    );
}

#[test]
fn the_backend_makes_a_lease_unit_and_a_target_inside_it_and_retires_them() {
    let backend = Backend::host().expect("the Job backend");
    let deadline = Instant::now() + Duration::from_secs(10);
    let spec = UnitSpec::run("r1", deadline);
    let recorded = std::cell::RefCell::new(None);
    let lease = backend
        .create(None, &spec, &|handle| {
            recorded.replace(Some(handle.clone()));
            Ok(())
        })
        .expect("a lease unit");
    let Some(Handle::Job { name, .. }) = recorded.borrow().clone() else {
        panic!("the name is recorded before anything runs");
    };
    assert!(super::is_run_job_name(&name));
    assert_eq!(backend.presence(lease.handle(), None), Presence::Present);
    let target_spec = UnitSpec::nested("r1".into(), Level::Target(0), deadline);
    let target = backend
        .create(Some(&lease), &target_spec, &|_| Ok(()))
        .expect("a target");
    let (program, args) = roles::argv();
    let env = roles::env("spawn-sleeper", "");
    let plan = Plan {
        program: &program,
        args: &args,
        env: &env,
        cwd: None,
        shares_output: false,
        low: false,
    };
    let held = backend.spawn(&target, &plan).expect("held");
    let running = held.release().expect("running");
    assert!(matches!(target.census(), Census::Populated { .. }));
    assert!(
        target
            .producer_job()
            .contains(&running.identity)
            .expect("read")
    );
    let at = Instant::now();
    assert_eq!(
        target.retire(StopReason::Cancel, Duration::from_secs(1)),
        Retirement::Proved(Proof::Kernel)
    );
    measured("target-retire", format!("{:?}", at.elapsed()));
    lease.close().expect("the lease unit closed");
}
