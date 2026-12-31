//! The darwin backend against a real macOS kernel. Each check that measures something prints one
//! `measured:` line, which a real-machine run collects with `--nocapture`.

mod producer;
mod roles;

use super::census::Leader;
use super::group::{Group, read};
use super::source::{Native as Libproc, ProcSource, Read};
use super::stop::{Kernel, Sig, Signals};
use crate::capabilities::{Enforcement, Probed, Proof};
use crate::isolation::handle::{Census, Handle, Presence, Retirement, Swept};
use crate::isolation::spec::{Level, UnitSpec};
use crate::isolation::stop::{StopReason, StopStep};
use crate::isolation::{Backend, poll};
use fastgate_base::process::{Birth, Identity};
use libproc::libproc::pid_rusage::{RUsageInfoV4, pidrusage};
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// The first line of `text` that holds `mark`, from `mark` on. A role's line follows the test
/// harness's own words on the same line.
fn after<'a>(text: &'a str, mark: &str) -> Option<&'a str> {
    text.lines()
        .find_map(|line| line.find(mark).map(|at| &line[at..]))
}

fn measured(check: &str, what: impl std::fmt::Display) {
    println!("measured: {check}: {what}");
}

fn wait_for(path: &Path) -> u32 {
    assert!(
        poll::wait(Duration::from_secs(10), || path.exists()),
        "{} never appeared",
        path.display()
    );
    std::fs::read_to_string(path)
        .expect("its ID")
        .trim()
        .parse()
        .expect("a number")
}

fn exited(group: &mut Group, limit: Duration) -> bool {
    poll::wait(limit, || {
        group.try_wait().is_ok_and(|status| status.is_some())
    })
}

fn retired(group: &mut Group) {
    group
        .retire(Instant::now() + Duration::from_secs(10))
        .expect("waited")
        .expect("retired");
}

fn alive(pid: u32) -> bool {
    matches!(Libproc.read(pid), Read::Live(_))
}

#[test]
fn the_darwin_backend_declares_a_policed_budget_from_its_own_footprint() {
    let backend = Backend::host().expect("the host backend");
    let declared = backend.declared();
    assert_eq!(
        declared.memory_cap,
        Probed::Known(Enforcement::Policed {
            every: Duration::from_millis(100)
        })
    );
    let own = Libproc
        .footprint(std::process::id())
        .expect("own footprint");
    measured("own-footprint-bytes", own);
}

/// A listing with no process in it succeeds, whatever an earlier call left in `errno`.
#[test]
fn a_group_and_a_parent_without_processes_are_empty_after_another_call_failed() {
    let mut child = Command::new("/usr/bin/true").spawn().expect("started");
    let gone = child.id();
    child.wait().expect("reaped");
    for list in [Libproc::group, Libproc::children] {
        std::fs::metadata("/no/such/file").expect_err("a failed call");
        assert_eq!(list(&Libproc, gone), Ok(Vec::new()));
    }
}

/// Darwin cannot read the BSD record of the zombie leader its supervisor holds; the census still
/// counts it as ended, so the group retires.
#[test]
fn a_held_zombie_leader_counts_as_ended_and_its_group_retires() {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", "(sleep 0.6) & sleep 0.2; exit 0"]);
    let mut group = Group::spawn(&mut command, None).expect("started");
    let leader = group.id();
    assert!(
        exited(&mut group, Duration::from_secs(10)),
        "the leader exits"
    );
    measured("held-zombie-read", format!("{:?}", Libproc.read(leader)));
    let started = Instant::now();
    retired(&mut group);
    measured(
        "held-zombie-retired-after-ms",
        started.elapsed().as_millis(),
    );
    assert_eq!(group.census(), Census::Empty(Proof::Observed));
}

/// A grandchild that starts a session of its own is found by its parent's fork event, counted as
/// escaped, and frozen and killed by the hard stop.
#[test]
fn a_setsid_escapee_is_tracked_frozen_and_killed() {
    let file = roles::scratch("escapee");
    let mut group =
        Group::spawn(&mut roles::command("escape", file.to_str().unwrap()), None).expect("started");
    let started = Instant::now();
    let escapee = wait_for(&file);
    let seen = poll::wait(Duration::from_millis(900), || {
        let _ = group.try_wait();
        group.watch().tracker().tracks(escapee)
    });
    measured(
        "escapee-found-by-fork-event",
        format!("{seen} after {} ms", started.elapsed().as_millis()),
    );
    assert!(poll::wait(Duration::from_secs(3), || {
        let _ = group.try_wait();
        group.watch().tracker().tracks(escapee)
    }));
    assert!(group.watch().escaped() >= 1, "counted as escaped");
    group.stop(StopStep::Hard).expect("stopped");
    retired(&mut group);
    assert!(!alive(escapee), "the escapee was killed");
}

/// A grandchild whose parent exits at once and which starts a session of its own is reparented to
/// launchd: it is found only when its parent's fork event came in time.
#[test]
fn a_double_fork_orphan_is_found_or_reported() {
    let file = roles::scratch("orphan");
    let mut group = Group::spawn(
        &mut roles::command("double-fork", file.to_str().unwrap()),
        None,
    )
    .expect("started");
    // The supervisor follows the group as it runs, as a session's watch thread does every 20 ms.
    assert!(poll::wait(Duration::from_secs(10), || {
        let _ = group.try_wait();
        file.exists()
    }));
    let orphan = wait_for(&file);
    let found = poll::wait(Duration::from_millis(1500), || {
        let _ = group.try_wait();
        group.watch().tracker().tracks(orphan)
    });
    let members: Vec<u32> = group
        .watch()
        .tracker()
        .members()
        .iter()
        .map(|member| member.pid)
        .collect();
    measured(
        "double-fork-orphan-found",
        format!("{found}; orphan {orphan}; members seen {members:?}"),
    );
    group.stop(StopStep::Hard).expect("stopped");
    retired(&mut group);
    measured("double-fork-orphan-outlived-the-stop", alive(orphan));
    if alive(orphan) {
        let _ = nix::sys::signal::kill(
            nix::unistd::Pid::from_raw(orphan as i32),
            nix::sys::signal::Signal::SIGKILL,
        );
    }
}

/// Whether the kqueue reports a fork for a child made by `posix_spawn`, as Rust's `Command` makes
/// one, and for one made by `fork`, as a shell makes one.
#[test]
fn fork_events_for_posix_spawn_and_for_fork() {
    use super::events::Kqueue;
    use super::watch::ForkEvents;
    for (how, mut command) in [
        ("posix_spawn", roles::command("spawn-later", "")),
        ("fork", {
            let mut sh = Command::new("/bin/sh");
            sh.args(["-c", "sleep 0.3; /bin/sleep 2 & wait"]);
            sh
        }),
    ] {
        let mut child = command.stdout(Stdio::null()).spawn().expect("started");
        let mut queue = Kqueue::new().expect("a kqueue");
        queue.watch(child.id()).expect("watched");
        let at = Instant::now();
        let mut forked = None;
        while at.elapsed() < Duration::from_secs(2) && forked.is_none() {
            let events = queue.drain().expect("drained");
            if events.iter().any(|event| event.forked) {
                forked = Some(at.elapsed().as_millis());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        measured("fork-event", format!("{how}: {forked:?} ms"));
        let _ = child.kill();
        let _ = child.wait();
    }
}

/// A test harness that handles the terminate and job-control signals ignores a polite stop; the
/// freeze and the kill still end it.
#[test]
fn a_harness_that_handles_job_control_signals_is_still_frozen_and_killed() {
    let mut command = roles::command("jobcontrol", "");
    command.stdout(Stdio::piped());
    let mut group = Group::spawn(&mut command, None).expect("started");
    let out = group
        .child_mut()
        .and_then(|c| c.stdout.take())
        .expect("out");
    // The reader stays open, so the role never dies of a closed pipe.
    let mut out = BufReader::new(out);
    let mut line = String::new();
    while !line.contains("handling") {
        line.clear();
        assert!(
            out.read_line(&mut line).expect("read") > 0,
            "the role ended"
        );
    }
    group.stop(StopStep::Polite).expect("asked");
    let ignored = !exited(&mut group, Duration::from_millis(500));
    measured("jobcontrol-ignored-polite-stop", ignored);
    let started = Instant::now();
    group.stop(StopStep::Hard).expect("killed");
    assert!(exited(&mut group, Duration::from_secs(5)), "killed");
    measured("jobcontrol-killed-after-ms", started.elapsed().as_millis());
    retired(&mut group);
    drop(out);
}

/// The policer kills a fast allocator on its first sample over the budget. The overshoot is the
/// allocator's largest footprint, which the kernel keeps in the zombie's usage record, past the
/// budget.
#[test]
fn the_policer_overshoot_on_a_fast_allocator() {
    let budget = 512u64 << 20;
    let mut group =
        Group::spawn(&mut roles::command("alloc-fast", ""), Some(budget)).expect("started");
    let started = Instant::now();
    assert!(exited(&mut group, Duration::from_secs(30)), "policed");
    let kill = group.watch().policed().expect("a policed kill");
    let max = pidrusage::<RUsageInfoV4>(group.id() as i32)
        .map(|usage| usage.ri_lifetime_max_phys_footprint)
        .unwrap_or(0);
    measured(
        "policer",
        format!(
            "budget {budget} sampled {} lifetime-max {max} overshoot {} after {} ms",
            kill.sampled,
            max.saturating_sub(budget),
            started.elapsed().as_millis()
        ),
    );
    assert!(kill.sampled > budget);
    retired(&mut group);
}

/// What eight leaves that each fork every 10 ms cost the tracker, against a full scan of the user's
/// processes every 25 ms, the supervisor's earlier way.
#[test]
fn tracker_cost_with_eight_parallel_leaves() {
    let window = Duration::from_secs(3);
    let mut groups: Vec<Group> = (0..8)
        .map(|_| Group::spawn(&mut roles::command("forker", "4"), None).expect("started"))
        .collect();
    let end = Instant::now() + window;
    let mut spent = Duration::ZERO;
    while Instant::now() < end {
        for group in &mut groups {
            let at = Instant::now();
            let _ = group.try_wait();
            spent += at.elapsed();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let end = Instant::now() + window;
    let mut full = Duration::ZERO;
    let mut scans = 0u32;
    while Instant::now() < end {
        let at = Instant::now();
        for pid in Libproc.all().expect("listed") {
            let _ = Libproc.read(pid);
        }
        full += at.elapsed();
        scans += 1;
        std::thread::sleep(Duration::from_millis(25));
    }
    let per_second = |d: Duration| d.as_micros() / u128::from(window.as_secs().max(1) as u32);
    measured(
        "tracker-cost-us-per-second",
        format!(
            "kqueue-and-1s-scan {} (8 groups) vs 25ms-full-scan {} ({scans} scans)",
            per_second(spent),
            per_second(full)
        ),
    );
    for group in &mut groups {
        group.stop(StopStep::Hard).expect("stopped");
        retired(group);
    }
}

/// Without the spawn lock a spawn on another thread can inherit a pipe made for this one before
/// it is marked close-on-exec, and this reader then waits for that process's end. Counts slow
/// reads out of many, without the lock and with it.
#[test]
fn the_pipe_leak_without_and_with_the_spawn_lock() {
    for locked in [false, true] {
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done = stop.clone();
        let spawner = std::thread::spawn(move || {
            let mut kids = Vec::new();
            while !done.load(std::sync::atomic::Ordering::Relaxed) {
                let mut sleeper = Command::new("/bin/sleep");
                sleeper
                    .arg("1")
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null());
                let child = if locked {
                    fastgate_base::launch::locked(|| sleeper.spawn())
                } else {
                    sleeper.spawn()
                };
                if let Ok(child) = child {
                    kids.push(child);
                }
                kids.retain_mut(|kid| kid.try_wait().ok().flatten().is_none());
                while kids.len() > 40 {
                    let _ = kids.remove(0).wait();
                }
            }
            for mut kid in kids {
                let _ = kid.wait();
            }
        });
        let trials = 300;
        let mut slow = 0;
        for _ in 0..trials {
            let mut echo = Command::new("/bin/echo");
            echo.arg("hi").stdin(Stdio::null()).stdout(Stdio::piped());
            let at = Instant::now();
            let child = if locked {
                fastgate_base::launch::locked(|| echo.spawn())
            } else {
                echo.spawn()
            }
            .expect("echo");
            let _ = child.wait_with_output().expect("read to its end");
            if at.elapsed() > Duration::from_millis(500) {
                slow += 1;
            }
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        spawner.join().expect("joined");
        measured(
            if locked {
                "pipe-leak-with-lock"
            } else {
                "pipe-leak-without-lock"
            },
            format!("{slow} of {trials} reads waited past 500 ms"),
        );
        if locked {
            assert_eq!(slow, 0, "the spawn lock closes the window");
        }
    }
}

/// The launcher calls `setsid` and loses its terminal; the foreground that started it keeps it.
/// Runs only on a terminal, as a run under `script` gives it.
#[test]
fn a_foreground_keeps_its_terminal_after_a_child_starts_a_session() {
    let Ok(tty) = std::fs::OpenOptions::new().read(true).open("/dev/tty") else {
        measured("foreground-terminal", "skipped: no terminal");
        return;
    };
    let output = roles::command("tty-after-setsid", "")
        .output()
        .expect("the child ran");
    let text = String::from_utf8_lossy(&output.stdout);
    let child_tty = after(&text, "tty-open")
        .unwrap_or("tty-open: none")
        .to_owned();
    let again = std::fs::OpenOptions::new()
        .read(true)
        .open("/dev/tty")
        .is_ok();
    let foreground = rustix::termios::tcgetpgrp(&tty)
        .ok()
        .map(|group| group == rustix::process::getpgrp());
    measured(
        "foreground-terminal",
        format!(
            "child {child_tty}; child wrote to its inherited output: {}; parent reopens: {again}; parent still foreground: {foreground:?}",
            text.contains("child-wrote")
        ),
    );
    assert!(again, "the foreground keeps its terminal");
    assert!(child_tty.contains("error"), "{child_tty}");
}

/// The body of the `launcher` role: leads a session as a lease's unit, keeps its ledger at the
/// path `file`, starts a sleeper in a nested target group as fastgate does, says so, and sleeps.
pub(super) fn launcher(file: &str) {
    let backend = Backend::host().expect("the host backend");
    let deadline = Instant::now() + Duration::from_secs(5);
    let spec = UnitSpec::run("r2-launcher", deadline).swap_inherited();
    let lease = backend.create(None, &spec, &|_| Ok(())).expect("a session");
    lease.keep_ledger(Path::new(file)).expect("a ledger");
    let target_spec = UnitSpec::nested("r2-launcher".into(), Level::Target(0), deadline);
    let target = backend
        .create(Some(&lease), &target_spec, &|_| Ok(()))
        .expect("a target group");
    let held = backend
        .spawn(&target, &mut roles::command("sleep", ""))
        .expect("a sleeper");
    // Let the session watch record the sleeper in the ledger before the parent kills this launcher.
    let sleeper = held.identity().clone();
    let recorded = poll::wait(Duration::from_secs(2), || {
        crate::isolation::darwin::ledger::read(Path::new(file))
            .ok()
            .flatten()
            .is_some_and(|members| members.contains(&sleeper))
    });
    assert!(recorded, "the session ledger recorded the sleeper");
    println!("sleeper {}", sleeper.pid);
    let _ = std::io::Write::flush(&mut std::io::stdout());
    std::thread::sleep(Duration::from_secs(120));
    drop((held, target, lease));
}

/// A launcher killed with SIGKILL leaves its session running. Its ledger and a scan of its session
/// keep the session present; a sweep then ends it, and it reads absent. A sweep is refused while
/// the launcher lives, and two sweepers that race end the session once.
#[test]
fn presence_and_sweep_after_the_launcher_is_killed() {
    let ledger = roles::scratch("launch.members");
    let mut launcher = roles::command("launcher", ledger.to_str().unwrap())
        .stdout(Stdio::piped())
        .spawn()
        .expect("a launcher");
    let out = launcher.stdout.take().expect("out");
    let mut lines = BufReader::new(out).lines();
    let sleeper: u32 = lines
        .by_ref()
        .map_while(Result::ok)
        .find_map(|line| after(&line, "sleeper ").map(|at| at["sleeper ".len()..].to_owned()))
        .expect("the sleeper's ID")
        .trim()
        .parse()
        .expect("a number");
    let leader = Identity::of(launcher.id()).expect("read").expect("running");
    let handle = Handle::Session {
        leader: leader.clone(),
        session: launcher.id(),
    };
    let backend = Backend::host().expect("the host backend");
    assert_eq!(
        backend.presence_in(&handle, None, Some(&ledger)),
        Presence::Present
    );
    let refused = backend.sweep(&handle, &leader, Some(&ledger));
    assert!(refused.is_err(), "a live launcher's session is never swept");
    assert!(alive(sleeper), "a refused sweep sends nothing");
    let stranger = Identity::this().expect("this process");
    assert!(backend.sweepable(&handle, &stranger).is_err());
    launcher.kill().expect("killed");
    let _ = launcher.wait();
    let at = Instant::now();
    let present = backend.presence_in(&handle, None, Some(&ledger));
    measured("presence-after-launcher-kill", format!("{present:?}"));
    assert_eq!(present, Presence::Present, "the sleeper still runs");
    assert!(backend.occupants(&handle, Some(&ledger)).contains(&sleeper));
    // Two sweepers that race end the session once, and neither fails.
    let racing = std::thread::scope(|scope| {
        let one = scope.spawn(|| backend.sweep(&handle, &leader, Some(&ledger)));
        let two = scope.spawn(|| backend.sweep(&handle, &leader, Some(&ledger)));
        [one.join().expect("one"), two.join().expect("two")]
    });
    let [swept, other] = racing;
    let swept = swept.expect("swept");
    assert!(
        matches!(other, Ok(Swept::Sent | Swept::Gone(_))),
        "{other:?}"
    );
    let gone = poll::wait(Duration::from_secs(5), || {
        backend.presence_in(&handle, None, Some(&ledger)) == Presence::Absent
    });
    measured(
        "sweep-after-launcher-kill",
        format!(
            "{swept:?}; absent: {gone} after {} ms",
            at.elapsed().as_millis()
        ),
    );
    assert!(matches!(swept, Swept::Sent | Swept::Gone(_)));
    assert!(gone, "the session reads absent once swept");
    assert!(!alive(sleeper), "the sleeper was ended");
}

/// A new session has the number of a dead launcher's, as when the launcher's ID was given out again.
/// It is somebody else's, so a sweep for the dead launcher ends nothing in it.
#[test]
fn a_sweep_leaves_the_session_of_whoever_has_the_dead_launchers_id_now() {
    let ledger = roles::scratch("stranger.members");
    let mut shell = roles::command("launcher", ledger.to_str().unwrap())
        .stdout(Stdio::piped())
        .spawn()
        .expect("a session");
    let mut lines = BufReader::new(shell.stdout.take().expect("out")).lines();
    let line = lines
        .by_ref()
        .map_while(Result::ok)
        .find_map(|line| after(&line, "sleeper ").map(|at| at["sleeper ".len()..].to_owned()));
    let sleeper: u32 = line.expect("its child").trim().parse().expect("a number");
    let now = Identity::of(shell.id()).expect("read").expect("running");
    let Birth::Darwin { start_sec, .. } = now.birth else {
        panic!("a Darwin birth")
    };
    let dead = Identity {
        birth: Birth::Darwin {
            start_sec: start_sec - 60,
            start_usec: 0,
        },
        ..now
    };
    let handle = Handle::Session {
        leader: dead.clone(),
        session: shell.id(),
    };
    let backend = Backend::host().expect("the host backend");
    let presence = backend.presence_in(&handle, None, None);
    let swept = backend.sweep(&handle, &dead, None);
    let hit = poll::wait(Duration::from_millis(500), || {
        !alive(shell.id()) || !alive(sleeper)
    });
    let _ = (shell.kill(), shell.wait());
    let _ = Kernel.process(sleeper, Sig::Kill);
    assert!(!hit, "{presence:?} {swept:?}");
    assert_eq!(presence, Presence::Absent);
    assert_eq!(swept, Ok(Swept::Gone(Proof::Observed)));
}

/// The body of the `lifecycle` role: a lease's session and a target's group, made, recorded, run,
/// stopped and shown empty through the backend, then a line that says so.
pub(super) fn lifecycle() {
    let backend = Backend::host().expect("the host backend");
    let recorded = std::sync::Mutex::new(Vec::new());
    let record = |handle: &Handle| {
        recorded.lock().unwrap().push(handle.clone());
        Ok(())
    };
    let mut spec = UnitSpec::run("r2-life", Instant::now() + Duration::from_secs(5));
    spec.memory = Some(1 << 30);
    let lease = backend.create(None, &spec, &record).expect("a session");
    assert_eq!(
        recorded.lock().unwrap().len(),
        1,
        "recorded before any work"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let target_spec = UnitSpec::nested("r2-life".into(), Level::Target(0), deadline);
    let target = backend
        .create(Some(&lease), &target_spec, &record)
        .expect("a target group");
    assert!(
        backend
            .spawn(&lease, &mut roles::command("sleep", ""))
            .is_err(),
        "a process group cannot start directly in a session"
    );
    let held = backend
        .spawn(&target, &mut roles::command("sleep", ""))
        .expect("started");
    let running = held.release().expect("released");
    assert!(matches!(target.census(), Census::Populated { .. }));
    let membership = backend.membership(lease.handle(), &running.identity);
    assert_eq!(membership, crate::isolation::handle::Membership::Member);
    let at = Instant::now();
    let retirement = target.retire(StopReason::Cancel, Duration::from_secs(1));
    let target_ms = at.elapsed().as_millis();
    assert_eq!(retirement, Retirement::Proved(Proof::Observed));
    let lease_census = poll::wait(Duration::from_secs(5), || {
        lease.census() == Census::Empty(Proof::Observed)
    });
    assert!(lease_census, "the session is shown empty");
    let evidence = lease.seen(Proof::Observed);
    println!(
        "lifecycle ok: membership {membership:?}; target retired in {target_ms} ms; escaped {}",
        evidence.escaped
    );
    let _ = std::io::Write::flush(&mut std::io::stdout());
    lease.close().expect("closed");
}

/// The backend's whole life cycle, in a process that can lead a session.
#[test]
fn the_backend_lease_and_target_life_cycle() {
    let output = roles::command("lifecycle", "").output().expect("ran");
    let text = String::from_utf8_lossy(&output.stdout);
    let line = after(&text, "lifecycle ok").unwrap_or_else(|| {
        panic!(
            "no life cycle: {text}\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    measured("lifecycle", line);
    assert!(output.status.success());
}

/// A group's leader read through the census's seam is the process the group started.
#[test]
fn a_group_reads_its_own_leader() {
    let mut group = Group::spawn(&mut roles::command("sleep", ""), None).expect("started");
    let leader = read(group.id()).expect("readable");
    assert_eq!(&leader.identity, group.leader());
    assert_eq!(leader.group, group.id());
    let _ = Leader::NONE;
    group.stop(StopStep::Hard).expect("stopped");
    retired(&mut group);
}
