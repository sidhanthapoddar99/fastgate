use super::{ALL, assert_all_hit, fixture, guard_off, statuses};
use crate::common::{Sample, code, interrupt};
use fastgate_queue::{Class, Store};
use std::{
    fs,
    io::Write,
    process::Command,
    thread,
    time::{Duration, Instant},
};

const PEER: &str = "hook-fixture-peer";
const HOOK: &str = "gate-check = ['/bin/sh', './verify-hook']";

#[test]
fn changing_the_hook_while_its_grant_waits_refuses_the_stale_command() {
    if guard_off() {
        return;
    }
    let sample = fixture::project(true);
    reserve_one_suite_thread(&sample);
    install_marker_hook(&sample);
    assert_all_hit(&fixture::warm(&sample, ALL));
    let marker = sample.dir.path().join(".git/stale-hook-ran");
    fs::remove_file(&marker).expect("the warm-up really ran the original hook");

    let (doc, out) = wait_and_change_hook(&sample);

    assert!(
        !marker.exists(),
        "the old hook ran after its declaration changed: {doc}"
    );
    assert_eq!(code(&out), 3, "{doc}");
    assert_eq!(doc["exit_code"], 3, "{doc}");
    assert_eq!(
        statuses(&doc),
        ["passed", "passed", "passed", "could-not-run"]
    );
}

fn wait_and_change_hook(sample: &Sample) -> (serde_json::Value, std::process::Output) {
    let peer = super::super::fixture();
    let peer_root = peer.dir.path();
    super::super::fifo(&peer_root.join(".git/release"));
    let store = store(sample);
    thread::scope(|scope| {
        let mut gate = None;
        let mut changed = false;
        let stopped = interrupt::interrupt_after_inspecting_barrier(
            &mut peer_command(sample, &peer),
            &peer_root.join(".git/ready"),
            || {
                gate = Some(scope.spawn(|| fixture::gate_output(sample, ALL, &[])));
                changed = wait_for_hook_ticket(&store);
                if changed {
                    let config = sample.dir.path().join("fastgate.toml");
                    let current = fs::read_to_string(&config).unwrap();
                    assert!(current.contains(HOOK));
                    fs::write(config, current.replace(HOOK, "gate-check = ['/bin/false']"))
                        .unwrap();
                }
            },
        );
        assert_eq!(code(&stopped), 130, "{stopped:?}");
        let result = gate.unwrap().join().unwrap();
        assert!(
            changed,
            "the hook never waited for the peer's grant: {}",
            result.0
        );
        result
    })
}

fn install_marker_hook(sample: &Sample) {
    let mut hook = fs::OpenOptions::new()
        .append(true)
        .open(sample.dir.path().join("verify-hook"))
        .unwrap();
    writeln!(hook, "printf 'old hook ran\\n' > .git/stale-hook-ran").unwrap();
}

fn reserve_one_suite_thread(sample: &Sample) {
    let host = crate::queue::queue(sample)["machine"]["threads"]
        .as_u64()
        .unwrap();
    let reserve = host
        .checked_sub(2)
        .expect("the holder fixture needs two host threads");
    let path = sample.home.path().join("fastgate/fastgate.toml");
    let config = fs::read_to_string(&path).unwrap().replace(
        "[reserve]",
        &format!("[reserve]\ncpu = '{reserve}'\nedit-lane = '50%'"),
    );
    fs::write(path, config).unwrap();
}

fn store(sample: &Sample) -> Store {
    interrupt::active_store(&sample.runtime().join("fastgate/queue"))
}

fn peer_command(sample: &Sample, peer: &Sample) -> Command {
    let mut command = sample.command();
    command.current_dir(peer.dir.path()).args([
        "queue",
        "exec",
        "--json",
        "--target",
        PEER,
        "--threads",
        "1",
        "--memory",
        "64MiB",
        "--",
        "sh",
        "-ec",
        "touch .git/ready; exec cat .git/release",
    ]);
    command
}

fn wait_for_hook_ticket(store: &Store) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let scan = store.scan().unwrap();
        if scan
            .tickets
            .iter()
            .any(|ticket| ticket.who.target == "gate-check" && ticket.who.class == Class::Suite)
        {
            assert_eq!(scan.leases.len(), 1);
            assert_eq!(scan.leases[0].lease.ticket.who.target, PEER);
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::park_timeout(Duration::from_millis(20));
    }
}
