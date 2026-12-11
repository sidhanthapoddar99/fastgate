use super::*;
use crate::isolation::systemd::cgroup::manager;
use std::fs;

fn kills(dir: &Path, count: u64) {
    let text = format!("low 0\nhigh 0\nmax 3\noom 1\noom_kill {count}\n");
    fs::write(dir.join(EVENTS), text).expect("fixture counters");
}

fn collect(dir: &Path) {
    fs::remove_file(dir.join(EVENTS)).expect("fixture counters go with the cgroup");
    fs::remove_dir(dir).expect("collect the fixture cgroup");
}

#[test]
fn a_target_scope_is_answered_for_by_its_slice_until_both_are_gone() {
    let root = tempfile::tempdir().expect("fixture");
    let slice = root.path().join("target.slice");
    let scope = slice.join("w.scope");
    fs::create_dir_all(&scope).expect("fixture scope");
    kills(&slice, 2);
    kills(&scope, 0);
    let held = ScopeKills::hold(&scope, true).expect("baseline");
    assert_eq!(held.rose(), Ok(false));
    kills(&scope, 1);
    assert_eq!(held.rose(), Ok(true), "the scope's own count");
    collect(&scope);
    assert_eq!(
        held.rose(),
        Ok(false),
        "a kill before the hold is not this scope's"
    );
    kills(&slice, 3);
    assert_eq!(held.rose(), Ok(true), "the slice outlives the scope");
    fs::remove_file(slice.join(EVENTS)).expect("lose the counter");
    assert!(held.rose().is_err(), "an unreadable count proves nothing");
    fs::remove_dir(&slice).expect("stop the target's slice");
    let gone = held.rose().expect_err("a stopped slice rules out no kill");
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
        ScopeKills::hold(&scope, true).is_err(),
        "a target's scope cannot be held without its slice's count"
    );
    let held = ScopeKills::hold(&scope, false).expect("the scope's own baseline");
    // The lease slice also counts the run's targets, so its rise is not the launcher's.
    kills(&lease, 5);
    assert_eq!(held.rose(), Ok(false));
    collect(&scope);
    assert!(held.rose().is_err(), "a gone launcher scope proves nothing");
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

/// Stops the fixture's slice, and with it every process left in its scope.
struct Stopped(String);

impl Drop for Stopped {
    fn drop(&mut self) {
        let _ = manager::user_command("systemctl")
            .args(["--user", "stop", "--", &self.0])
            .output();
    }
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
    let name = format!(
        "fgwhole{}n{}",
        std::process::id(),
        fastgate_base::time::now_ms()
    );
    let stopped = Stopped(format!("{name}.slice"));
    let (go, sleeper) = (root.path().join("go"), root.path().join("sleeper"));
    let script = r#"sleep 120 & echo $! > "$1"; while [ ! -e "$2" ]; do sleep 0.01; done
( echo 1000 > /proc/self/oom_score_adj; x=$(head -c 536870912 /dev/zero | tr '\0' a) )
wait"#;
    let mut child = manager::user_command("systemd-run")
        .args(["--user", "--scope", "--quiet", "--expand-environment=no"])
        .arg(format!("--slice={name}.slice"))
        .arg(format!("--unit={name}.scope"))
        .args(["-p", "MemoryMax=128M", "-p", "MemorySwapMax=0"])
        .args([
            "-p",
            "OOMPolicy=continue",
            "--",
            "sh",
            "-c",
            script,
            "fixture",
        ])
        .arg(&sleeper)
        .arg(&go)
        .spawn()
        .expect("start the fixture scope");
    assert!(
        wait_for(Duration::from_secs(10), || fs::read_to_string(&sleeper)
            .is_ok_and(|pid| pid.ends_with('\n'))),
        "the fixture never started its sleeper"
    );
    let pid: u32 = fs::read_to_string(&sleeper)
        .expect("sleeper")
        .trim()
        .parse()
        .expect("sleeper PID");
    let dir = cgroup::of_process(pid).expect("the sleeper's scope");
    assert!(
        dir.ends_with(format!("{name}.slice/{name}.scope")),
        "{dir:?}"
    );
    let counted = ScopeKills::hold(&dir, true).expect("baseline");
    end_whole(&dir, Instant::now() + Duration::from_secs(5)).expect("watch the scope");
    fs::write(dir.join("memory.oom.group"), "0").expect("reset the group bit");
    assert_eq!(
        fs::read_to_string(dir.join("memory.oom.group")).expect("group bit"),
        "0\n"
    );
    fs::write(&go, "").expect("release the allocator");
    let whole = wait_for(Duration::from_secs(10), || !populated(&dir));
    let rose = counted.rose();
    drop(stopped);
    let _ = child.wait();
    assert!(
        whole,
        "the shell and its sleeper outlived the OOM kill beside them"
    );
    assert_eq!(rose, Ok(true));
}
