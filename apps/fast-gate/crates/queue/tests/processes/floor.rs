//! The floor while a run works: its command is ended when available memory falls below the floor,
//! or cannot be read, after the run was admitted.

use super::{held, helper, serial};
use fast_gate_queue::{Class, Ended, Finished, Launch, Lease, Queue, RunId, Started, Wait};
use std::path::Path;
use std::time::{Duration, Instant};

/// Hold a live payload on a channel until the floor retires it.
fn run_then(dir: &Path, change: impl FnOnce(&Path)) -> Ended {
    use fast_gate_queue::machine::procs::exited_within;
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
    let Launch::Started(started) = lease
        .launch(&payload, |cmd| {
            cmd.stdin(input);
        })
        .expect("launch")
    else {
        panic!("no cancel was asked for");
    };
    let mut run = helper::HeldLaunch::new(started, gate);
    let proof = run.gate.ready();
    change(&meminfo);
    // The watchdog cannot make a retirement pass. If the launcher stays live, unwind
    // closes the fixture channel and reaps the launcher.
    assert_eq!(
        exited_within(&proof.launcher, Duration::from_secs(15)),
        Ok(true),
        "the floor did not retire the live payload"
    );
    let ended = run.wait().expect("the run ends").ended;
    assert!(
        !natural.exists(),
        "the payload reached its normal exit: {ended:?}"
    );
    ended
}

#[test]
fn a_drop_below_the_floor_after_admission_stops_the_run() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let ended = run_then(dir.path(), |m| {
        let next = m.with_extension("next");
        std::fs::write(&next, "MemAvailable: 524288 kB\n").expect("512 MiB free, below 1 GiB");
        std::fs::rename(next, m).expect("replace the reading");
    });
    let Ended::Retired(why) = ended else {
        panic!("{ended:?}");
    };
    assert!(why.contains("below the floor of 1.0 GiB"), "{why}");
}

#[test]
fn an_unreadable_reading_stops_the_run() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let ended = run_then(dir.path(), |m| std::fs::remove_file(m).expect("rm"));
    let Ended::Retired(why) = ended else {
        panic!("{ended:?}");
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
    let Launch::Started(started) = lease.launch(&payload, |_| {}).expect("launch") else {
        panic!("not started")
    };
    let finished = started.wait().expect("settled");
    assert!(
        matches!(finished.ended, Ended::Retired(ref why) if why.contains("machine memory low"))
    );
    if q.scopes && fast_gate_queue::scope::available() {
        let peak = finished.measured.expect("peak on an aborted run").peak;
        assert!((4 << 20..64 << 20).contains(&peak), "{peak}");
    }
}

/// The run's grant. The helper's allocation is four times this, so only the kernel can end it.
const OOM_CAP: u64 = 256 << 20;
const OOM_RUN: &str = "oom-launcher";

#[test]
fn a_kernel_oom_that_kills_the_launcher_still_reports_memory_retirement() {
    use fast_gate_queue::machine::procs::exited_within;

    let _one = serial();
    let root = tempfile::tempdir().expect("fixture");
    let q = helper::queue(root.path());
    if !q.scopes || !fast_gate_queue::scope::available() {
        return;
    }
    let (_lease, started, mut gate) = start_oom_fixture(&q);
    let proof = gate.ready().duplicate();
    wait_for_start_receipt(&started);
    let run = RunId::new(OOM_RUN).expect("id");
    let record = q.store.launch_record(&run).expect("read launch");
    let record = record.expect("launch record");
    let dir = record.slice_dir.clone().expect("owned slice");
    let scope = dir.join(record.scope.as_ref().expect("launcher scope"));
    capped_without_throttle(&dir, &scope);
    let ack = q.store.root().join("launch");
    let ack = ack.join(record.ack.expect("start receipt"));
    let mut cleanup = held::SliceCleanup::new(q.store.lease_path(&run).with_extension("run"));
    cleanup.remember();
    gate.send(b"limit-set\n");
    let launcher_gone = exited_within(&proof.launcher, Duration::from_secs(10));
    assert_eq!(launcher_gone, Ok(true));
    let payload_gone = exited_within(&proof.payload, Duration::from_secs(2));
    assert_eq!(payload_gone, Ok(true));
    assert_interrupted_receipt(&ack);
    let finished = started.wait().expect("verified OOM with proven unlink");
    assert_memory_retirement(&finished, &dir);
}

/// Starts the helper under [`OOM_CAP`], held at its barrier until the test sends `limit-set`.
fn start_oom_fixture(q: &Queue) -> (Lease, Box<Started>, held::Gate) {
    let mut request = helper::request(OOM_RUN, "p", Class::Suite, 1);
    request.ask.memory = OOM_CAP;
    let mut lease = q.admit(request, Wait::No, &mut |_| {}).expect("lease");
    let (gate, input) = held::Gate::new();
    let mut worker = helper::launcher();
    *worker.last_mut().expect("internal helper mode") = "fgq-oom-scope".into();
    let mut command = vec![
        "/bin/bash".into(),
        "-c".into(),
        format!("{}\nexec \"$@\"", held::barrier_script()).into(),
        "oom-launcher-fixture".into(),
    ];
    command.extend(worker);
    let launch = lease.launch(&command, |cmd| {
        cmd.stdin(input);
    });
    let Launch::Started(started) = launch.expect("launch") else {
        panic!("the command did not start");
    };
    (lease, started, gate)
}

fn wait_for_start_receipt(started: &Started) {
    let cutoff = Instant::now() + Duration::from_secs(10);
    while started.command_identity().is_none() {
        assert!(
            Instant::now() < cutoff,
            "the launcher never wrote its start receipt"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn capped_without_throttle(dir: &Path, scope: &Path) {
    for group in [dir, scope] {
        let max = std::fs::read_to_string(group.join("memory.max")).expect("kernel memory cap");
        assert_eq!(max.trim().parse::<u64>(), Ok(OOM_CAP));
    }
    let group_kill = std::fs::read_to_string(scope.join("memory.oom.group")).expect("OOM group");
    assert_eq!(group_kill.trim(), "1");
    // The slice's throttle below its cap would hold the allocation for tens of seconds before
    // the hard limit, and raise the machine's memory pressure for every other test meanwhile.
    // Only the hard limit's kill is under test, so the fixture lifts the throttle.
    std::fs::write(dir.join("memory.high"), "max").expect("lift the fixture's throttle");
}

/// The launcher died with the payload: it wrote its start but no end or final sample.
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
    let Ended::Retired(why) = &finished.ended else {
        panic!("{finished:?}");
    };
    assert!(why.contains("OOM kill"), "{why}");
    assert!(
        finished.measured.is_none(),
        "the fallback supplies a verdict only"
    );
    assert!(!dir.exists(), "the original cgroup must be gone");
}
