//! The floor while a run works: its command is ended when available memory falls below the floor,
//! or cannot be read, after the run was admitted.

use super::{held, helper, serial};
use fastgate_base::RunId;
use fastgate_queue::{Ended, Finished, Lease, Queue, Started};
use fastgate_schedule::{Class, Wait};
use std::path::Path;
use std::time::{Duration, Instant};

/// Hold a live payload on a channel until the floor retires it.
fn run_then(dir: &Path, change: impl FnOnce(&Path, &Queue)) -> Finished {
    use fastgate_queue::machine::procs::exited_within;
    let meminfo = dir.join("meminfo");
    std::fs::write(&meminfo, "MemAvailable: 33554432 kB\n").expect("32 GiB free");
    let mut q = helper::queue(dir);
    q.meminfo = meminfo.clone();
    let request = helper::request("r", "p", Class::Suite, 1);
    let mut lease = q.admit(request, Wait::No, &mut |_| {}).expect("a lease");
    let natural = dir.join("normal-exit");
    let (gate, input) = held::Gate::new();
    let payload = [
        "/bin/bash".into(),
        "-c".into(),
        format!("{}\n: > \"$1\"", held::hold_script()).into(),
        "floor-fixture".into(),
        natural.clone().into_os_string(),
    ];
    let started = helper::started(lease.launch(&payload, |cmd| {
        cmd.stdin(input);
    }));
    let mut run = helper::HeldLaunch::new(started, gate);
    let proof = run.gate.ready();
    change(&meminfo, &q);
    // The watchdog cannot make a retirement pass. If the launcher stays live, unwind
    // closes the fixture channel and reaps the launcher.
    assert_eq!(
        exited_within(&proof.launcher, Duration::from_secs(15)),
        Ok(true),
        "the floor did not retire the live payload"
    );
    let finished = run.wait().expect("the run ends");
    assert!(
        !natural.exists(),
        "the payload reached its normal exit: {finished:?}"
    );
    finished
}

#[test]
fn a_drop_below_the_floor_after_admission_stops_the_run() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let finished = run_then(dir.path(), |m, _| drop_below_the_floor(m));
    assert_below_the_floor(&finished);
}

fn drop_below_the_floor(meminfo: &Path) {
    let next = meminfo.with_extension("next");
    std::fs::write(&next, "MemAvailable: 524288 kB\n").expect("512 MiB free, below 1 GiB");
    std::fs::rename(next, meminfo).expect("replace the reading");
}

fn assert_below_the_floor(finished: &Finished) {
    assert!(!finished.hard_memory_limit);
    let Ended::Retired(why) = &finished.ended else {
        panic!("{finished:?}");
    };
    assert!(why.contains("below the floor of 1.0 GiB"), "{why}");
}

/// The queue's folder takes no new file, as on a full disk, so the decision to stop the run cannot
/// be written down. The run still ends for the floor, and says so.
#[test]
fn a_run_stopped_for_the_floor_says_so_when_the_decision_cannot_be_written() {
    use std::os::unix::fs::PermissionsExt;
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let mode = |root: &Path, bits| {
        std::fs::set_permissions(root, std::fs::Permissions::from_mode(bits)).expect("mode")
    };
    let mut root = None;
    let finished = run_then(dir.path(), |m, q| {
        mode(q.store.root(), 0o500);
        root = Some(q.store.root().to_path_buf());
        drop_below_the_floor(m);
    });
    mode(&root.expect("the queue's folder"), 0o700);
    assert_below_the_floor(&finished);
}

#[test]
fn an_unreadable_reading_stops_the_run() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let finished = run_then(dir.path(), |m, _| std::fs::remove_file(m).expect("rm"));
    assert!(!finished.hard_memory_limit);
    let Ended::Retired(why) = finished.ended else {
        panic!("{finished:?}");
    };
    assert!(why.contains("could not be read"), "{why}");
}

#[test]
fn a_capped_allocation_is_retired_with_an_observed_peak() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let meminfo = dir.path().join("meminfo");
    std::fs::write(&meminfo, "MemAvailable: 33554432 kB\n").expect("stable reading");
    let q = helper::queue(dir.path());
    let mut lease = q
        .admit(
            helper::request("allocate", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("a lease");
    let mut payload = helper::launcher();
    *payload.last_mut().expect("internal child mode") = "fgq-allocate".into();
    payload.push(meminfo.into());
    let started = helper::started(lease.launch(&payload, |_| {}));
    let finished = started.wait().expect("settled");
    assert!(
        matches!(finished.ended, Ended::Retired(ref why) if why.contains("machine memory low"))
    );
    if q.scopes && fastgate_queue::scope::available() {
        let peak = finished.measured.expect("peak on an aborted run").peak;
        assert!((4 << 20..64 << 20).contains(&peak), "{peak}");
    }
}

#[test]
fn a_sampled_write_cap_stops_the_owned_live_tree() {
    use fastgate_queue::launch::{Interrupt, Role, StartWait};
    let _one = serial();
    // The sampled cap counts storage I/O. The system temp directory can be tmpfs.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR"))
        .expect("create the write-cap fixture in Cargo's test output directory");
    let meminfo = dir.path().join("meminfo");
    std::fs::write(&meminfo, "MemAvailable: 33554432 kB\n").expect("stable reading");
    let mut q = helper::queue(dir.path());
    q.scopes = false;
    let mut lease = q
        .admit(
            helper::request("write-cap", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let (_gate, input) = held::Gate::new();
    let payload = [
        "/bin/bash".into(),
        "-c".into(),
        "dd if=/dev/zero of=\"$1\" bs=1048576 count=16 conv=fsync status=none || exit 4; read -r -t 15".into(),
        "write-fixture".into(),
        dir.path().join("writes").into_os_string(),
    ];
    let interrupt = Interrupt::catch().expect("interrupt");
    // The payload holds after writing so its normal completion cannot be confused with a live
    // write-cap stop.
    let finished = lease
        .run_to_end(
            &payload,
            StartWait::No,
            (Role::WriteCapped(8 << 20), &interrupt),
            |cmd| {
                cmd.stdin(input);
            },
            |_| |_: &Path| {},
        )
        .expect("settled")
        .expect("started");
    assert!(
        matches!(finished.ended, Ended::Retired(ref why) if why.starts_with("write cap exceeded")),
        "{finished:?}"
    );
    assert_eq!(finished.write_cap, Some("sampled"));
}

/// A writer that exits before the first poll still owes its writes.
/// The launcher has to count them even after the process is gone.
#[test]
fn a_sampled_write_cap_counts_a_writer_that_exits_immediately() {
    let _one = serial();
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("disk fixture");
    let payload = [
        "dd".into(),
        "if=/dev/zero".into(),
        format!("of={}", dir.path().join("writes").display()).into(),
        "bs=1048576".into(),
        "count=4".into(),
        "conv=fsync".into(),
        "status=none".into(),
    ];
    assert_write_cap(&capped(dir.path(), &payload));
}

/// The coordinator exits green. Its child writes only when the launcher
/// asks leftovers to stop, after normal polling has ended.
#[test]
fn a_sampled_write_cap_counts_a_leftover_that_flushes_on_term() {
    let _one = serial();
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("disk fixture");
    let writes = dir.path().join("writes");
    let script = r#"
import os, signal, sys
def flush(*args):
    with open(sys.argv[1], "wb") as f:
        f.write(bytes(4 << 20))
        f.flush()
        os.fsync(f.fileno())
    os._exit(0)
signal.signal(signal.SIGTERM, flush)
if os.fork():
    os._exit(0)
signal.alarm(150)
signal.pause()
"#;
    let payload = [
        "python3".into(),
        "-c".into(),
        script.into(),
        writes.clone().into_os_string(),
    ];
    let finished = capped(dir.path(), &payload);
    assert_eq!(finished.left, 1, "{finished:?}");
    assert_eq!(std::fs::metadata(writes).unwrap().len(), 4 << 20);
    assert_write_cap(&finished);
}

fn capped(dir: &Path, payload: &[std::ffi::OsString]) -> Finished {
    use fastgate_queue::launch::{Interrupt, Role, StartWait};
    let mut q = helper::queue(dir);
    q.scopes = false;
    let mut lease = q
        .admit(
            helper::request("short-writer", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("lease");
    let interrupt = Interrupt::catch().expect("interrupt");
    lease
        .run_to_end(
            payload,
            StartWait::No,
            (Role::WriteCapped(1 << 20), &interrupt),
            |_| {},
            |_| |_: &Path| {},
        )
        .expect("settled")
        .expect("started")
}

fn assert_write_cap(finished: &Finished) {
    assert!(
        matches!(finished.ended, Ended::Retired(ref why) if why.starts_with("write cap exceeded")),
        "{finished:?}"
    );
    assert_eq!(finished.write_cap, Some("sampled"));
}

pub(super) const OOM_CAP: u64 = 256 << 20;
const OOM_RUN: &str = "oom-launcher";

#[test]
fn a_nested_scope_oom_does_not_retire_the_passing_outer_run() {
    if fastgate_exec::outside::reran() {
        return;
    }
    if let Some(finished) = finish_after_nested_allocation(128 << 20) {
        assert!(!finished.hard_memory_limit, "{finished:?}");
        assert!(
            matches!(finished.ended, Ended::Exited(status) if status.success()),
            "{finished:?}"
        );
    }
}

#[test]
fn an_outer_cap_oom_retires_the_run_when_the_victim_is_in_a_nested_scope() {
    if fastgate_exec::outside::reran() {
        return;
    }
    if let Some(finished) = finish_after_nested_allocation(384 << 20) {
        assert!(finished.hard_memory_limit, "{finished:?}");
        assert!(
            matches!(finished.ended, Ended::Retired(ref why) if why.contains("hard memory cap") && why.contains("OOM")),
            "{finished:?}"
        );
    }
}

fn finish_after_nested_allocation(cap: u64) -> Option<Finished> {
    let _one = serial();
    let root = tempfile::tempdir().expect("fixture");
    let q = helper::queue(root.path());
    if !q.scopes || !fastgate_queue::scope::available() {
        return None;
    }
    let (_lease, started, gate) = start_oom_fixture(&q);
    let mut run = helper::HeldLaunch::new(started, gate);
    run.gate.ready();
    let id = RunId::new(OOM_RUN).expect("id");
    let record = q
        .store
        .launch_record(&id)
        .expect("read launch")
        .expect("launch record");
    let dir = record.slice_dir.expect("owned slice");
    let scope = dir.join(record.scope.expect("launcher scope"));
    capped_without_throttle(&dir, &scope);
    quiet_kernel_oom(&dir, cap);
    let events =
        std::fs::read_to_string(dir.join("memory.events.local")).expect("outer cap events");
    let oom = events
        .lines()
        .find_map(|line| line.strip_prefix("oom "))
        .expect("local OOM counter")
        .parse::<u64>()
        .expect("numeric OOM counter");
    assert_eq!(oom > 0, cap > OOM_CAP, "{events}");
    // The allocation has already retired and its charged pages were released before the
    // waiter starts sampling. The containing slice must still report its kernel high-water mark.
    let peak = std::fs::read_to_string(dir.join("memory.peak"))
        .ok()
        .map(|peak| peak.trim().parse::<u64>().expect("numeric kernel peak"));
    run.gate.release();
    let finished = run.wait().expect("the outer run settled");
    if let Some(peak) = peak {
        assert!(finished.kernel_memory_peak >= Some(peak), "{finished:?}");
    }
    Some(finished)
}

#[test]
fn a_lost_launcher_settles_from_the_slice_kernel_oom_evidence() {
    if fastgate_exec::outside::reran() {
        return;
    }
    use fastgate_queue::machine::procs::exited_within;

    let _one = serial();
    let root = tempfile::tempdir().expect("fixture");
    let q = helper::queue(root.path());
    if !q.scopes || !fastgate_queue::scope::available() {
        return;
    }
    let (_lease, started, gate) = start_oom_fixture(&q);
    let mut run = helper::HeldLaunch::new(started, gate);
    let proof = run.gate.ready().duplicate();
    wait_for_start_receipt(run.started());
    let id = RunId::new(OOM_RUN).expect("id");
    let record = q
        .store
        .launch_record(&id)
        .expect("read launch")
        .expect("launch record");
    let dir = record.slice_dir.expect("owned slice");
    let scope = dir.join(record.scope.expect("launcher scope"));
    capped_without_throttle(&dir, &scope);
    let ack = q
        .store
        .root()
        .join("launch")
        .join(record.ack.expect("start receipt"));
    let mut cleanup = held::SliceCleanup::new(q.store.lease_path(&id).with_extension("run"));
    cleanup.remember();

    // Lose the launcher before applying pressure so it cannot write an end receipt.
    proof.kill_launcher();
    quiet_kernel_oom(&dir, 384 << 20);
    // The kernel can kill the held payload too. Release it if it is still alive.
    run.gate.release();
    assert_eq!(
        exited_within(&proof.payload, Duration::from_secs(4)),
        Ok(true)
    );
    assert_interrupted_receipt(&ack);
    let finished = run.wait().expect("verified OOM with proven unlink");
    assert_memory_retirement(&finished, &dir);
}

/// A kernel OOM must end the whole launcher scope even if systemd has reset its group bit.
/// An enclosing launch can leave both the launcher and payload at the maximum OOM score.
/// A second kill can then take the launcher and its watch before it ends the sleeper.
#[test]
fn a_launcher_scope_oom_ends_the_whole_scope_without_a_failed_unit() {
    if fastgate_exec::outside::reran() {
        return;
    }
    use fastgate_queue::machine::procs::exited_within;

    let _one = serial();
    let root = tempfile::tempdir().expect("fixture");
    let q = helper::queue(root.path());
    if !q.scopes || !fastgate_queue::scope::available() {
        return;
    }
    let mut request = helper::request(OOM_RUN, "p", Class::Suite, 1);
    request.ask.memory = OOM_CAP;
    let mut lease = q.admit(request, Wait::No, &mut |_| {}).expect("lease");
    let (gate, input) = held::Gate::new();
    let sleeper = root.path().join("sleeper");
    let mut command: Vec<std::ffi::OsString> = vec![
        "/bin/bash".into(),
        "-c".into(),
        format!(
            "sleep 300 & echo $! > \"$1\" || exit 5\nshift\n{}\nexec \"$@\"",
            held::hold_script()
        )
        .into(),
        "oom-payload".into(),
        sleeper.clone().into_os_string(),
    ];
    command.extend(helper::launcher());
    *command.last_mut().expect("internal helper mode") = "fgq-oom-scope".into();
    command.push((OOM_CAP + (64 << 20)).to_string().into());
    let started = helper::started(lease.launch(&command, |cmd| {
        cmd.stdin(input);
    }));
    let mut run = helper::HeldLaunch::new(started, gate);
    let proof = run.gate.ready().duplicate();
    wait_for_start_receipt(run.started());
    let id = RunId::new(OOM_RUN).expect("id");
    let record = q
        .store
        .launch_record(&id)
        .expect("read launch")
        .expect("launch record");
    let dir = record.slice_dir.expect("owned slice");
    let unit = record.scope.expect("launcher scope");
    capped_without_throttle(&dir, &dir.join(&unit));
    let bit = dir.join(&unit).join("memory.oom.group");
    std::fs::write(&bit, "0").expect("reset the group bit as systemd does");
    assert_eq!(std::fs::read_to_string(&bit).expect("group bit"), "0\n");
    let mut cleanup = held::SliceCleanup::new(q.store.lease_path(&id).with_extension("run"));
    cleanup.remember();

    // Bash published the sleeper before signalling readiness. Pin it before
    // pressure so a fast exit cannot turn a missing PID into a passing test.
    let pid = std::fs::read_to_string(sleeper).expect("sleeper PID");
    let left = fastgate_queue::machine::procs::pin(pid.trim().parse().expect("PID"))
        .expect("live sleeper");
    watch_before_pressure(&dir, &unit, proof.launcher_pid);
    run.gate.release();
    assert_eq!(
        exited_within(&proof.payload, Duration::from_secs(15)),
        Ok(true)
    );
    assert_eq!(
        exited_within(&left, Duration::from_secs(15)),
        Ok(true),
        "the payload's sleeper outlived the OOM kill beside it"
    );
    assert_eq!(
        exited_within(&proof.launcher, Duration::from_secs(15)),
        Ok(true)
    );
    // Read before the waiter settles, which would clear a failed record.
    let shown = std::process::Command::new("systemctl")
        .args([
            "--user",
            "show",
            "-p",
            "Result",
            "-p",
            "ActiveState",
            "--",
            &unit,
        ])
        .output()
        .expect("ask systemd for the launcher scope");
    let shown = String::from_utf8_lossy(&shown.stdout);
    assert!(!shown.contains("oom-kill"), "{shown}");
    assert!(!shown.contains("ActiveState=failed"), "{shown}");
    let events = std::fs::read_to_string(dir.join("memory.events")).expect("run slice events");
    // The launcher can write its end receipt before the watch kills it, so the run is settled
    // either from that receipt or as a lost launcher; both are a memory retirement.
    let finished = run.wait().expect("verified OOM with proven unlink");
    let Ended::Retired(why) = &finished.ended else {
        panic!("{finished:?}");
    };
    assert!(
        why.contains("OOM kill in the") || why.contains("hard memory cap"),
        "{why}; {events}"
    );
    assert!(!dir.exists(), "the original cgroup must be gone");
}

/// Hold the launcher alive while the quiet sibling scope records a kernel kill.
pub(super) fn start_oom_fixture(q: &Queue) -> (Lease, Box<Started>, held::Gate) {
    let mut request = helper::request(OOM_RUN, "p", Class::Suite, 1);
    request.ask.memory = OOM_CAP;
    let mut lease = q.admit(request, Wait::No, &mut |_| {}).expect("lease");
    let (gate, input) = held::Gate::new();
    let command = ["/bin/bash".into(), "-c".into(), held::hold_script().into()];
    let launch = lease.launch(&command, |cmd| {
        cmd.stdin(input);
    });
    let started = helper::started(launch);
    (lease, started, gate)
}

fn quiet_kernel_oom(dir: &Path, cap: u64) {
    use std::os::unix::process::ExitStatusExt;

    let mut worker = helper::launcher();
    *worker.last_mut().expect("internal helper mode") = "fgq-oom-scope".into();
    worker.push((cap.min(OOM_CAP) + (64 << 20)).to_string().into());
    let output = std::process::Command::new("/bin/bash")
        .args(["-ec", include_str!("../fixtures/quiet_oom.sh"), "oom"])
        .arg(dir)
        .arg(cap.to_string())
        .args(worker)
        .output()
        .expect("start the bounded sibling allocator");
    assert_eq!(
        output.status.signal(),
        Some(9),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

pub(super) fn wait_for_start_receipt(started: &Started) {
    let cutoff = Instant::now() + Duration::from_secs(10);
    while started.command_identity().is_none() {
        assert!(
            Instant::now() < cutoff,
            "the launcher never wrote its start receipt"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Normally the waiter arms this watch. The test must inspect the unit before
/// waiting settles it and clears a failure. Pin the unreaped launcher in its
/// recorded scope and arm the same outside watch before the allocator starts.
fn watch_before_pressure(dir: &Path, unit: &str, launcher: u32) {
    use fastgate_exec::isolation::systemd::lease::Slice;

    let slice = Slice::from_dir(dir).expect("launcher's slice");
    assert_eq!(slice.scope, unit);
    let pin = std::fs::File::open(dir).expect("pin slice").into();
    let scope = slice
        .pin_launcher_scope(&pin, launcher)
        .expect("pin held launcher scope");
    slice
        .watch_launcher_scope(&scope)
        .expect("watch launcher scope");
}

fn capped_without_throttle(dir: &Path, scope: &Path) {
    for group in [dir, scope] {
        let max = std::fs::read_to_string(group.join("memory.max")).expect("kernel memory cap");
        assert_eq!(max.trim().parse::<u64>(), Ok(OOM_CAP));
    }
    let group_kill = std::fs::read_to_string(scope.join("memory.oom.group")).expect("OOM group");
    assert_eq!(group_kill.trim(), "1");
    let high = std::fs::read_to_string(dir.join("memory.high")).expect("throttle setting");
    assert_eq!(high.trim(), "max");
}

/// The fixture killed the launcher before it could write an end or final sample.
fn assert_interrupted_receipt(ack: &Path) {
    let receipt = std::fs::read_to_string(ack).expect("crashed launch receipt");
    // `started <pid> <birth> <scope invocation>`: the scope's own record stays checkable.
    let start = receipt.lines().find(|line| line.starts_with("started "));
    assert_eq!(
        start.map(|line| line.split(' ').count()),
        Some(4),
        "{receipt}"
    );
    let end = receipt.lines().find(|line| line.starts_with("end "));
    assert_eq!(end, None, "{receipt}");
}

fn assert_memory_retirement(finished: &Finished, dir: &Path) {
    assert!(finished.hard_memory_limit, "{finished:?}");
    let Ended::Retired(why) = &finished.ended else {
        panic!("{finished:?}");
    };
    assert!(
        why.contains("hard memory cap") && why.contains("OOM"),
        "{why}"
    );
    assert!(
        finished.measured.is_none(),
        "the fallback supplies a verdict only"
    );
    assert!(!dir.exists(), "the original cgroup must be gone");
}
