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
    let store = active_store(&queue);
    let live = store.root();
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
    let end = Instant::now() + Duration::from_secs(5);
    while claim.path().exists() && Instant::now() < end {
        store.cleanup();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!claim.path().exists(), "the sweep retired the claim");
}

fn active_store(path: &std::path::Path) -> fast_gate_queue::Store {
    let legacy = fast_gate_queue::Store::at(path).expect("fixture queue");
    if path.join("jobs.activation").is_file() {
        return legacy.activate_jobs().unwrap().store().unwrap();
    }
    legacy
}

struct RefusedStop {
    sample: Sample,
    path: String,
    real_path: String,
}

impl RefusedStop {
    fn new() -> Self {
        let sample = Sample::new();
        let shim = sample.dir.path().join("busctl");
        std::fs::write(
            &shim,
            r#"#!/bin/sh
case " $* " in
  *' org.freedesktop.systemd1.Unit Stop '*) exit 42 ;;
esac
PATH="$FG_REAL_PATH" exec busctl "$@"
"#,
        )
        .expect("write Stop refusal shim");
        std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o700))
            .expect("executable shim");
        let real_path = std::env::var("PATH").expect("PATH");
        let path = format!("{}:{real_path}", sample.dir.path().display());
        Self {
            sample,
            path,
            real_path,
        }
    }

    fn env(&self) -> [(&str, &str); 2] {
        [("PATH", &self.path), ("FG_REAL_PATH", &self.real_path)]
    }

    fn store(&self) -> fast_gate_queue::Store {
        active_store(&self.sample.runtime().join("fastgate/queue"))
    }

    fn assert_retirement_pending(&self, run: &fast_gate_queue::RunId) -> u32 {
        use fast_gate_queue::TreeState;

        let store = self.store();
        let record = store
            .launch_record(run)
            .expect("launch lookup")
            .expect("active launch");
        let dir = record.slice_dir.as_ref().expect("verified slice");
        let pin = std::fs::File::open(dir).expect("refused slice remains linked");
        assert!(rustix::fs::fstat(&pin).expect("cgroup stat").st_nlink > 0);
        assert_eq!(fast_gate_queue::store::populated(dir), Ok(false));
        assert_eq!(store.tree(run).expect("tree verdict"), TreeState::Unknown);
        store
            .scan()
            .expect("queue scan")
            .leases
            .iter()
            .find(|entry| entry.lease.run() == run)
            .expect("the original lease still charges admission")
            .lease
            .grant
            .threads
    }
}

impl Drop for RefusedStop {
    fn drop(&mut self) {
        let store = self.store();
        if let Ok(scan) = store.scan() {
            for live in scan.leases {
                if let Ok(Some(record)) = store.launch_record(live.lease.run()) {
                    record.stop_verified_slice();
                }
            }
        }
    }
}

#[test]
fn a_refused_empty_slice_keeps_its_charge_until_unlink_is_proved() {
    use fast_gate_queue::{RunId, TreeState};

    if guard_off() {
        return;
    }
    let fx = RefusedStop::new();
    let s = &fx.sample;
    let threads = fast_gate_queue::machine::own_threads().expect("caller width");
    std::fs::create_dir_all(s.home.path().join("fastgate")).expect("home");
    std::fs::write(
        s.home.path().join("fastgate/config.toml"),
        "[reserve]\ncpu = \"0\"\nmemory = \"0%\"\nmemory-floor = \"1MiB\"\nedit-lane = \"99%\"\n",
    )
    .expect("reserve policy");
    let (queue, out) = s.json(&["queue"]);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let machine = queue["queue"]["machine"]["threads"]
        .as_u64()
        .expect("machine width");
    if machine > u64::from(threads) {
        let policy = format!(
            "[reserve]\ncpu = \"{}\"\nmemory = \"0%\"\nmemory-floor = \"1MiB\"\nedit-lane = \"99%\"\n",
            machine - u64::from(threads)
        );
        std::fs::write(s.home.path().join("fastgate/config.toml"), policy).expect("caller reserve");
    }
    let (queue, _) = s.json(&["queue"]);
    let width = queue["queue"]["budget"]["lane_threads"]
        .as_u64()
        .expect("lane width")
        .to_string();
    let args = [
        "queue",
        "exec",
        "--json",
        "--edit",
        "--no-wait",
        "--threads",
        &width,
        "--memory",
        "8MiB",
        "--run",
    ];
    let refused = s.run_env(
        &[args.as_slice(), &["refused", "--", "touch", "ran"]].concat(),
        &fx.env(),
    );
    assert_eq!(code(&refused), 3, "{}", stdout(&refused));
    assert!(
        s.dir.path().join("ran").exists(),
        "the workload exited normally"
    );
    assert!(
        stdout(&refused).contains("retirement was not proved"),
        "{}",
        stdout(&refused)
    );
    let id = RunId::new("refused").expect("run ID");
    assert_eq!(fx.assert_retirement_pending(&id).to_string(), width);

    let next = [args.as_slice(), &["next", "--", "touch", "next-ran"]].concat();
    let blocked = s.run_env(&next, &fx.env());
    assert_eq!(code(&blocked), 3, "{}", stdout(&blocked));
    assert!(
        stdout(&blocked).contains(fast_gate_diag::codes::queue::WOULD_WAIT.id),
        "{}",
        stdout(&blocked)
    );
    assert!(!s.dir.path().join("next-ran").exists());
    let store = fx.store();
    let deadline = Instant::now() + Duration::from_secs(5);
    while store.tree(&id).expect("tree after a real Stop") != TreeState::Exited {
        assert!(
            Instant::now() < deadline,
            "the cleaner did not prove unlink"
        );
        store.cleanup();
        std::thread::sleep(Duration::from_millis(20));
    }
    let ran = s.run(&next);
    assert_eq!(code(&ran), 0, "{}", stdout(&ran));
}

#[test]
fn a_user_interrupt_reports_unproved_retirement_with_exit_130() {
    use fast_gate_queue::RunId;
    use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
    use std::process::Stdio;

    if guard_off() {
        return;
    }
    let fx = RefusedStop::new();
    let s = &fx.sample;
    std::fs::write(
        s.dir.path().join("fast-gate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"touch ready; exec sleep 60\"]\ntimeout = \"30s\"\n",
    ).expect("config");
    let mut child = s
        .command()
        .args(["run", "t", "--json"])
        .envs(fx.env())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start fast-gate");
    let deadline = s.await_admission(&mut child) + Duration::from_secs(20);
    while !s.dir.path().join("ready").exists() {
        assert!(Instant::now() < deadline, "producer did not start");
        assert!(
            child.try_wait().expect("status").is_none(),
            "fast-gate already exited"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let pidfd = pidfd_open(Pid::from_child(&child), PidfdFlags::empty()).expect("pin fixture");
    pidfd_send_signal(pidfd, Signal::INT).expect("interrupt fixture");
    let out = child.wait_with_output().expect("interrupted result");
    assert_eq!(code(&out), 130, "{}", stdout(&out));
    let output: serde_json::Value = serde_json::from_slice(&out.stdout).expect("one JSON report");
    assert_eq!(output["ok"], false);
    assert!(
        stdout(&out).contains("retirement was not proved"),
        "{}",
        stdout(&out)
    );
    let store = fx.store();
    let scan = store.scan().expect("queue scan");
    let id: &RunId = scan.leases.first().expect("retained grant").lease.run();
    assert!(fx.assert_retirement_pending(id) > 0);
}
