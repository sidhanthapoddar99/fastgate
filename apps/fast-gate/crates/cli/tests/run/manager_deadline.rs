use crate::common::{Sample, code, guard_off, stdout};
use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

#[test]
fn guard_and_queue_manager_calls_receive_the_target_start_budget() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    std::fs::write(
        s.dir.path().join("fast-gate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"true\"]\ntimeout = \"30s\"\n",
    )
    .expect("config");
    let dir = s.dir.path().join("bin");
    std::fs::create_dir(&dir).expect("shims");
    for tool in ["systemctl", "busctl"] {
        let file = dir.join(tool);
        std::fs::write(
            &file,
            r#"#!/bin/sh
case "$*" in
  '--user show -p ControlGroupId -- -.slice')
    budget=$SYSTEMD_BUS_TIMEOUT ;;
  *' StartTransientUnit '*)
    budget=${2#--timeout=} ;;
  *) PATH="$FG_REAL_PATH" exec "${0##*/}" "$@" ;;
esac
case "$budget" in
  *us) micros=${budget%us} ;;
  *) exit 82 ;;
esac
[ "$micros" -gt 15000000 ] && [ "$micros" -le 30000000 ] || exit 83
PATH="$FG_REAL_PATH" exec "${0##*/}" "$@"
"#,
        )
        .expect("write manager shim");
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o700)).expect("executable");
    }
    let real_path = std::env::var("PATH").expect("PATH");
    let path = format!("{}:{real_path}", dir.display());
    let out = s.run_env(
        &["run", "t", "--json"],
        &[("PATH", &path), ("FG_REAL_PATH", &real_path)],
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
}

#[test]
fn a_spawned_launcher_with_an_expired_ownership_probe_keeps_its_claim() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    std::fs::write(
        s.dir.path().join("fast-gate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"touch\", \"ran\"]\ntimeout = \"3s\"\n",
    )
    .expect("config");
    let shim = s.dir.path().join("systemctl");
    std::fs::write(
        &shim,
        r#"#!/bin/sh
case "$*" in
  *' -p ControlGroupId '*'fastgate_'*)
    echo "$$" >> "$FG_PROBES"
    exec /bin/sleep 10 ;;
esac
PATH="$FG_REAL_PATH" exec systemctl "$@"
"#,
    )
    .expect("manager shim");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700)).expect("executable");
    let real = std::env::var("PATH").expect("PATH");
    let path = format!("{}:{real}", s.dir.path().display());
    let probes = s.dir.path().join("probes");
    let began = Instant::now();
    let out = s.run_env(
        &["run", "t", "--json"],
        &[
            ("PATH", &path),
            ("FG_REAL_PATH", &real),
            ("FG_PROBES", probes.to_str().unwrap()),
        ],
    );
    let wall = began.elapsed();
    assert_eq!(code(&out), 3, "{}", stdout(&out));
    assert!(
        wall < Duration::from_secs(6),
        "settlement renewed the budget: {wall:?}"
    );
    assert_eq!(
        std::fs::read_to_string(probes)
            .expect("launcher probed ownership")
            .lines()
            .count(),
        1
    );
    assert!(!s.dir.path().join("ran").exists());

    let queue = s.runtime().join("fastgate/queue");
    let live = queue.join("v1");
    let ack = std::fs::read_dir(live.join("launch"))
        .expect("launch acknowledgements")
        .flatten()
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "ack"))
        .expect("failed launcher left its receipt");
    assert!(
        std::fs::read_to_string(ack.path())
            .unwrap()
            .contains("\nfailed ")
    );
    let claim = std::fs::read_dir(live.join("cleanup"))
        .expect("cleanup claims")
        .flatten()
        .find(|entry| entry.path().extension().is_some_and(|ext| ext == "monitor"))
        .expect("durable monitor claim was retained");
    let store = fast_gate_queue::Store::at(&queue).expect("fixture queue");
    let end = Instant::now() + Duration::from_secs(5);
    while claim.path().exists() && Instant::now() < end {
        store.cleanup();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!claim.path().exists(), "the sweep retired the claim");
}
