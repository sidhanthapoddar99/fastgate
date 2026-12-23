use super::tree::{hierarchical, marked_below, marked_below_after};
use super::*;
use crate::isolation::systemd::cgroup::manager;
use rustix::fs::{XattrFlags, setxattr};
use std::fs;

fn kills(dir: &Path, count: u64) {
    let text = format!("low 0\nhigh 0\nmax 3\noom 0\noom_kill {count}\n");
    fs::write(dir.join(EVENTS), text).expect("fixture counters");
}

fn collect(dir: &Path) {
    fs::remove_file(dir.join(EVENTS)).expect("fixture counters go with the cgroup");
    fs::remove_dir(dir).expect("collect the fixture cgroup");
}

fn target_pin(slice: &Path) -> Arc<OwnedFd> {
    let flags = OFlags::PATH | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    Arc::new(rustix::fs::open(slice, flags, Mode::empty()).expect("verified target"))
}

#[test]
fn a_command_scope_must_hold_the_gated_child_below_the_verified_target() {
    let root = tempfile::tempdir().unwrap();
    let slice = root.path().join("target.slice");
    let scope = slice.join("w.scope");
    fs::create_dir_all(&scope).unwrap();
    kills(&slice, 0);
    kills(&scope, 0);
    let target = target_pin(&slice);
    let hold = || ScopeKills::command(&scope, Arc::clone(&target), 4242);
    assert!(hold().is_err(), "no membership evidence");
    fs::write(scope.join("cgroup.procs"), "42\n42420\n").unwrap();
    assert!(hold().is_err(), "other processes do not prove ownership");
    fs::rename(&slice, root.path().join("old.slice")).unwrap();
    fs::create_dir_all(&scope).unwrap();
    kills(&slice, 0);
    kills(&scope, 0);
    fs::write(scope.join("cgroup.procs"), "4242\n").unwrap();
    assert!(
        hold().is_err(),
        "a replacement slice cannot supply the proof"
    );
    let replacement = target_pin(&slice);
    assert!(ScopeKills::command(&scope, Arc::clone(&replacement), 4242).is_ok());
    fs::remove_file(slice.join(EVENTS)).unwrap();
    assert!(ScopeKills::command(&scope, replacement, 4242).is_err());
}

#[test]
fn a_collected_command_uses_the_original_slice_and_keeps_oomd_marks() {
    let root = tempfile::tempdir_in("/dev/shm").expect("fixture with user xattrs");
    let slice = root.path().join("target.slice");
    let scope = slice.join("w.scope");
    fs::create_dir_all(&scope).unwrap();
    fs::write(scope.join("cgroup.procs"), "41\n4242\n").unwrap();
    kills(&slice, 2);
    kills(&scope, 0);
    let held = ScopeKills::command(&scope, target_pin(&slice), 4242).unwrap();
    assert_eq!(held.killed(), Ok(false));
    setxattr(&scope, "user.oomd_kill", b"invalid", XattrFlags::empty()).unwrap();
    assert!(
        held.killed().is_err(),
        "an unreadable mark is no clean result"
    );
    setxattr(&scope, "user.oomd_kill", b"1", XattrFlags::empty()).unwrap();
    fs::remove_file(scope.join("cgroup.procs")).unwrap();
    collect(&scope);
    assert_eq!(held.counted(), Ok(false));
    assert_eq!(held.killed(), Ok(true), "the mark survives collection");
    kills(&slice, 3);
    assert_eq!(held.counted(), Ok(true), "the slice still counts kills");
}

#[test]
fn a_target_scope_is_answered_for_by_its_slice_until_both_are_gone() {
    let root = tempfile::tempdir().expect("fixture");
    let slice = root.path().join("target.slice");
    let scope = slice.join("w.scope");
    fs::create_dir_all(&scope).expect("fixture scope");
    kills(&slice, 2);
    kills(&scope, 0);
    let held = ScopeKills::pinned(&scope, true).expect("baseline");
    assert_eq!(held.counted(), Ok(false));
    kills(&scope, 1);
    assert_eq!(held.counted(), Ok(true), "the scope's own count");
    // The kernel takes the counter away before the folder.
    fs::remove_file(scope.join(EVENTS)).expect("the counter goes first");
    assert_eq!(
        held.counted(),
        Ok(false),
        "a kill before the hold is not this scope's"
    );
    kills(&slice, 3);
    assert_eq!(held.counted(), Ok(true), "a kill as the scope goes");
    kills(&slice, 2);
    fs::remove_dir(&scope).expect("then the folder");
    assert_eq!(held.counted(), Ok(false));
    kills(&slice, 3);
    assert_eq!(held.counted(), Ok(true), "the slice outlives the scope");
    fs::remove_file(slice.join(EVENTS)).expect("lose the counter");
    assert!(
        held.counted().is_err(),
        "an unreadable count proves nothing"
    );
    fs::remove_dir(&slice).expect("stop the target's slice");
    let gone = held
        .counted()
        .expect_err("a stopped slice rules out no kill");
    assert!(gone.contains("cannot be ruled out"), "{gone}");
}

#[test]
fn a_launcher_scope_is_never_answered_for_by_its_slice() {
    let root = tempfile::tempdir().expect("fixture");
    let lease = root.path().join("lease.slice");
    let scope = lease.join("launcher.scope");
    fs::create_dir_all(&scope).expect("fixture scope");
    kills(&scope, 0);
    assert!(
        ScopeKills::pinned(&scope, true).is_err(),
        "a target's scope cannot be held without its slice's count"
    );
    let held = ScopeKills::pinned(&scope, false).expect("the scope's own baseline");
    // The lease slice also counts the run's targets, so its rise is not the launcher's.
    kills(&lease, 5);
    assert_eq!(held.counted(), Ok(false));
    collect(&scope);
    assert!(
        held.counted().is_err(),
        "a gone launcher scope proves nothing"
    );
}

#[test]
fn only_a_cgroup2_mount_that_counts_below_answers_for_collected_scopes() {
    const MOUNT: &str = "50 48 0:32 / /sys/fs/cgroup rw,nosuid,nodev,noexec,relatime shared:7 \
                         - cgroup2 cgroup2 rw,nsdelegate,memory_recursiveprot";
    const OTHER: &str = "30 1 0:26 / /dev/shm rw - tmpfs tmpfs rw,memory_localevents";
    assert_eq!(hierarchical(&format!("{OTHER}\n{MOUNT}")), Ok(()));
    let local = MOUNT.replace("rw,nsdelegate", "rw,memory_localevents,nsdelegate");
    let refused = hierarchical(&local).expect_err("local counts hide a collected scope's kill");
    assert!(refused.contains("memory_localevents"), "{refused}");
    assert!(
        hierarchical(&format!("{MOUNT}\n{local}")).is_err(),
        "the last mount at a point is the one in view"
    );
    assert!(
        hierarchical(OTHER).is_err(),
        "no cgroup2 mount proves nothing"
    );
}

/// A capture's scope systemd-oomd killed shows no kernel count; only the mark it leaves on the
/// scope, which a pin still reads after the scope is gone, tells the capture it was killed.
#[test]
fn a_scope_systemd_oomd_marked_is_killed_for_memory_after_it_is_gone() {
    let root = tempfile::tempdir_in("/dev/shm").expect("fixture with user xattrs");
    let slice = root.path().join("target.slice");
    let scope = slice.join("w.scope");
    fs::create_dir_all(&scope).expect("fixture scope");
    kills(&slice, 0);
    kills(&scope, 0);
    let held = ScopeKills::pinned(&scope, true).expect("baseline");
    assert_eq!(held.killed(), Ok(false));
    rustix::fs::setxattr(
        &scope,
        "user.oomd_kill",
        b"2",
        rustix::fs::XattrFlags::empty(),
    )
    .expect("mark the scope");
    collect(&scope);
    assert_eq!(
        held.counted(),
        Ok(false),
        "systemd-oomd raises no kernel count"
    );
    assert_eq!(held.killed(), Ok(true), "the mark is read through the pin");
}

/// A kill the watch could not make is made again on the next poll, until the scope reads empty,
/// even though the count it acted on does not rise again.
#[test]
fn a_kill_the_watch_could_not_make_is_tried_again_until_the_scope_is_empty() {
    let root = tempfile::tempdir().expect("fixture");
    let dir = root.path().join("w.scope");
    fs::create_dir(&dir).expect("fixture scope");
    kills(&dir, 0);
    fs::write(dir.join("cgroup.events"), "populated 1\nfrozen 0\n").expect("events");
    fs::write(dir.join("cgroup.procs"), "").expect("no listed process");
    let scope = Watched {
        dir: dir.clone(),
        fd: pin(&dir).expect("pin"),
        seen: Mutex::new(Seen {
            kills: 0,
            marked: false,
            ending: false,
        }),
    };
    kills(&dir, 1);
    // No `cgroup.kill` yet, as on a kernel without it: the write fails.
    assert!(scope.poll());
    let kill = dir.join("cgroup.kill");
    fs::write(&kill, "").expect("the control file appears");
    assert!(scope.poll());
    assert_eq!(
        fs::read_to_string(&kill).expect("kill"),
        "1",
        "the kill is made again"
    );
    fs::write(&kill, "").expect("clear");
    fs::write(dir.join("cgroup.events"), "populated 0\nfrozen 0\n").expect("empty");
    assert!(scope.poll());
    assert!(!lock(&scope.seen).ending, "an empty scope needs no kill");
    assert!(scope.poll());
    assert_eq!(
        fs::read_to_string(&kill).expect("kill"),
        "",
        "no kill once it is empty"
    );
}

/// A scope on the watch's list that no thread polls unless one already runs, so the test decides
/// when it is polled and dropped.
fn listed(dir: &Path) -> Arc<Watched> {
    let scope = Arc::new(Watched {
        dir: dir.to_owned(),
        fd: pin(dir).expect("pin"),
        seen: Mutex::new(Seen {
            kills: 0,
            marked: false,
            ending: false,
        }),
    });
    lock(&SCOPES).push(Arc::clone(&scope));
    scope
}

/// The run's last check lists the watched scopes before it reads what the watch kept of the
/// scopes it dropped, and the watch keeps a removed scope's marks before it drops the scope, so a
/// scope the watch drops between the two reads is still found. The watch's own poll and drop run
/// between the reads here, so the order is checked without a race.
#[test]
fn a_scope_the_watch_drops_during_the_last_check_is_still_found() {
    let root = tempfile::tempdir_in("/dev/shm").expect("fixture with user xattrs");
    let slice = root.path().join("lease.slice");
    let dir = slice.join("w0.scope");
    fs::create_dir_all(&dir).expect("fixture scope");
    kills(&dir, 0);
    let scope = listed(&dir);
    let found = marked_below_after(&slice, || {
        // systemd-oomd kills in the scope and marks it, systemd collects it, the watch drops it.
        setxattr(&dir, "user.oomd_kill", b"1", XattrFlags::empty()).expect("mark the scope");
        collect(&dir);
        assert!(!scope.poll(), "a removed scope leaves the watch");
        forget(&[Arc::clone(&scope)]);
    });
    assert_eq!(found, Ok(Some(dir)));
}

/// A removed scope whose marks the watch could not read may have been killed in, so the run's
/// last check fails closed on it after the scope has left the watch.
#[test]
fn a_dropped_scope_whose_marks_could_not_be_read_fails_the_last_check() {
    let root = tempfile::tempdir_in("/dev/shm").expect("fixture with user xattrs");
    let slice = root.path().join("lease.slice");
    let dir = slice.join("w0.scope");
    fs::create_dir_all(&dir).expect("fixture scope");
    kills(&dir, 0);
    setxattr(&dir, "user.oomd_ooms", b"x", XattrFlags::empty()).expect("an unreadable mark");
    let scope = listed(&dir);
    collect(&dir);
    assert!(!scope.poll(), "a removed scope leaves the watch");
    forget(&[scope]);
    let why = marked_below(&slice).expect_err("an unread mark rules out no kill");
    assert!(why.contains("user.oomd_ooms could not be read"), "{why}");
}

/// A child with a tighter limit can run out of memory and exit cleanly. After the child is
/// collected only the slice's hierarchical counter still records its refused allocation.
#[test]
fn a_child_oom_without_a_kill_keeps_the_pass_out_of_the_store() {
    let root = tempfile::tempdir_in("/dev/shm").expect("fixture with user xattrs");
    let lease = root.path();
    let events = lease.join(EVENTS);
    let local = "max 0\noom 0\noom_kill 0\n";
    fs::write(lease.join("memory.events.local"), local).expect("no local event");
    kills(lease, 0);
    assert_eq!(memory_kills_below(lease), Ok(None), "reclaim alone");

    fs::write(&events, "max 3\noom 1\noom_kill 0\n").expect("a child ran out of memory");
    let why = memory_kills_below(lease)
        .expect("readable")
        .expect("a child OOM prevents reuse");
    assert!(why.contains("OOM") && !why.contains("killed"), "{why}");

    fs::write(&events, "max 3\noom_kill 0\n").expect("missing count");
    assert!(memory_kills_below(lease).is_err());
}

/// systemd-oomd marks only the cgroup it kills, and the kernel counts nothing for it, so the run's
/// final check reads the marks of every cgroup below its unit as well as the kernel's count.
#[test]
fn a_run_finds_a_kill_for_memory_anywhere_below_its_unit() {
    let root = tempfile::tempdir_in("/dev/shm").expect("fixture with user xattrs");
    let lease = root.path().join("lease.slice");
    let scope = lease.join("run.slice").join("t.slice").join("w.scope");
    fs::create_dir_all(&scope).expect("fixture tree");
    kills(&lease, 0);
    assert_eq!(memory_kills_below(&lease), Ok(None));
    rustix::fs::setxattr(
        &scope,
        "user.oomd_kill",
        b"1",
        rustix::fs::XattrFlags::empty(),
    )
    .expect("mark a scope deep in the tree");
    let marked = memory_kills_below(&lease)
        .expect("readable")
        .expect("the mark");
    assert!(marked.contains("systemd-oomd killed processes in") && marked.contains("w.scope"));
    kills(&lease, 2);
    let counted = memory_kills_below(&lease)
        .expect("readable")
        .expect("the count");
    assert!(
        counted.contains("killed 2 process(es) for memory"),
        "{counted}"
    );
    fs::remove_file(lease.join(EVENTS)).expect("lose the count");
    assert!(
        memory_kills_below(&lease).is_err(),
        "an unread count proves nothing"
    );
}

/// Stops the fixture's slice, and with it every process left in its scope.
struct Stopped(String);

impl Drop for Stopped {
    fn drop(&mut self) {
        let _ = manager::user_command("systemctl")
            .args(["--user", "stop", "--", &self.0])
            .output();
    }
}

/// Runs `script` in a scope alone in its slice, and returns its folder once the script has put a
/// sleeper's process ID in `$1`. `$2` is the file `go`, also in `root`.
fn started_scope(
    label: &str,
    limits: &[&str],
    script: &str,
    root: &Path,
) -> (Stopped, std::process::Child, PathBuf) {
    let now = fastgate_base::time::now_ms();
    let name = format!("{label}{}n{now}", std::process::id());
    let stopped = Stopped(format!("{name}.slice"));
    let sleeper = root.join("sleeper");
    let child = manager::user_command("systemd-run")
        .args(["--user", "--scope", "--quiet", "--expand-environment=no"])
        .arg(format!("--slice={name}.slice"))
        .arg(format!("--unit={name}.scope"))
        .args(limits)
        .args(["-p", "OOMPolicy=continue", "--", "sh", "-c"])
        .args([script, "fixture"])
        .args([&sleeper, &root.join("go")])
        .spawn()
        .expect("start the fixture scope");
    assert!(
        wait_for(Duration::from_secs(10), || fs::read_to_string(&sleeper)
            .is_ok_and(|pid| pid.ends_with('\n'))),
        "the fixture never started its sleeper"
    );
    let pid = fs::read_to_string(&sleeper).expect("sleeper");
    let pid: u32 = pid.trim().parse().expect("sleeper PID");
    let dir = cgroup::of_process(pid).expect("the sleeper's scope");
    let unit = format!("{name}.slice/{name}.scope");
    assert!(dir.ends_with(unit), "{dir:?}");
    (stopped, child, dir)
}

fn populated(dir: &Path) -> bool {
    fs::read_to_string(dir.join("cgroup.events"))
        .is_ok_and(|events| events.lines().any(|line| line == "populated 1"))
}

fn wait_for(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while !done() {
        if Instant::now() >= end {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// systemd writes the group bit back to 0 when it applies a unit's settings again, here at the
/// worst moment: after fastgate set it and before the workload runs. The kernel then kills only
/// the subshell that buffers past the cap, and the watch still ends the shell and its sleeper.
/// The subshell and its pipeline offer themselves first, so the kernel's further kills while the
/// victim's memory is freed land on them, never on the shell or the sleeper.
#[test]
fn a_scope_whose_group_bit_was_reset_still_ends_whole_on_an_oom_kill() {
    assert!(manager::available(), "the test needs the user manager");
    let root = tempfile::tempdir().expect("fixture");
    let go = root.path().join("go");
    let script = r#"sleep 120 & echo $! > "$1"; while [ ! -e "$2" ]; do sleep 0.01; done
( echo 1000 > /proc/self/oom_score_adj; x=$(head -c 536870912 /dev/zero | tr '\0' a) )
wait"#;
    let limits = ["-p", "MemoryMax=128M", "-p", "MemorySwapMax=0"];
    let (stopped, mut child, dir) = started_scope("fgwhole", &limits, script, root.path());
    let counted = ScopeKills::pinned(&dir, true).expect("baseline");
    end_whole(&dir, Instant::now() + Duration::from_secs(30)).expect("watch the scope");
    fs::write(dir.join("memory.oom.group"), "0").expect("reset the group bit");
    assert_eq!(
        fs::read_to_string(dir.join("memory.oom.group")).expect("group bit"),
        "0\n"
    );
    fs::write(&go, "").expect("release the allocator");
    let whole = wait_for(Duration::from_secs(10), || !populated(&dir));
    let rose = counted.killed();
    drop(stopped);
    let _ = child.wait();
    assert!(
        whole,
        "the shell and its sleeper outlived the OOM kill beside them"
    );
    assert_eq!(rose, Ok(true));
}

/// systemd-oomd kills by signal and marks the scope, and the kernel counts nothing. The watch
/// reads the mark and ends the whole scope, here a scope where nothing else would end it.
#[test]
fn a_watched_scope_ends_whole_when_systemd_oomd_marks_it() {
    assert!(manager::available(), "the test needs the user manager");
    let root = tempfile::tempdir().expect("fixture");
    let script = r#"sleep 120 & echo $! > "$1"; wait"#;
    let (stopped, mut child, dir) = started_scope("fgmark", &[], script, root.path());
    end_whole(&dir, Instant::now() + Duration::from_secs(30)).expect("watch the scope");
    rustix::fs::setxattr(
        &dir,
        "user.oomd_ooms",
        b"1",
        rustix::fs::XattrFlags::empty(),
    )
    .expect("stand in for systemd-oomd");
    let whole = wait_for(Duration::from_secs(5), || !populated(&dir));
    let seen = marked_below(dir.parent().expect("the fixture slice"));
    drop(stopped);
    let _ = child.wait();
    assert!(whole, "the marked scope kept running");
    assert_eq!(seen, Ok(Some(dir)), "the run's final check finds the mark");
}
