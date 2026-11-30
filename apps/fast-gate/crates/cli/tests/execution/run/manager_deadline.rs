use crate::common::interrupt::{RefusedStop, active_store, interrupt_when_ready};
use crate::common::{EXEC_FIXTURE_MEMORY, Sample, code, guard_off, stdout};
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
fn a_junit_target_waits_for_the_gated_scopes_invocation() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    std::fs::write(
        s.dir.path().join("fast-gate.toml"),
        r#"[target.t]
runner = "command"
command = ["sh", "-c", "test -f scope-verified && echo '<testsuite><testcase name=\"verified\" time=\"0.01\"/></testsuite>' > \"$FASTGATE_JUNIT\""]
junit = true
timeout = "30s"
"#,
    ).expect("config");
    let shim = s.dir.path().join("systemctl");
    std::fs::write(
        &shim,
        r#"#!/bin/sh
case " $* " in
    *' -p ControlGroup -p ControlGroupId -p InvocationID -- '*.scope' ')
        for unit do :; done
        owner=$("$FG_SYSTEMCTL" --user show --value -p Description -- "$unit") || exit "$?"
        case "$owner" in
            'fast-gate '*'/0')
                reply=$("$FG_SYSTEMCTL" "$@") || exit "$?"
                invocation=$(printf '%s\n' "$reply" | sed -n 's/^InvocationID=//p')
                case "$invocation" in
                    ''|00000000000000000000000000000000) ;;
                    *)
                        if [ ! -f "$FG_FIRST_PROBE" ]; then
                            touch "$FG_FIRST_PROBE"
                            printf '%s\n' "$reply" | sed 's/^InvocationID=.*/InvocationID=/'
                            exit "$?"
                        fi
                        touch "$FG_SCOPE_VERIFIED" ;;
                esac
                printf '%s\n' "$reply"
                exit "$?" ;;
        esac ;;
esac
exec "$FG_SYSTEMCTL" "$@"
"#,
    )
    .expect("systemctl shim");
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o700)).expect("executable");
    let real_path = std::env::var("PATH").expect("PATH");
    let systemctl = std::env::split_paths(&real_path)
        .map(|dir| dir.join("systemctl"))
        .find(|program| program.is_file())
        .expect("systemctl");
    let path = format!("{}:{real_path}", s.dir.path().display());
    let first = s.dir.path().join("first-scope-probe");
    let verified = s.dir.path().join("scope-verified");
    let out = s.run_env(
        &["run", "t", "--json"],
        &[
            ("PATH", &path),
            ("FG_SYSTEMCTL", systemctl.to_str().expect("systemctl path")),
            ("FG_FIRST_PROBE", first.to_str().expect("first marker")),
            (
                "FG_SCOPE_VERIFIED",
                verified.to_str().expect("verified marker"),
            ),
        ],
    );
    assert!(
        first.exists(),
        "the fixture suppressed the first invocation"
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(verified.exists());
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
case " $* " in
  *' -p ControlGroup -p ControlGroupId -p InvocationID -- '*.scope' ')
    for unit do :; done
    owner=$(PATH="$FG_REAL_PATH" systemctl --user show --value -p Description -- "$unit") || exit "$?"
    case "$owner" in
        'fast-gate launch '*)
            echo "$$" >> "$FG_PROBES"
            exec /bin/sleep 10 ;;
    esac ;;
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

#[test]
fn a_refused_empty_slice_keeps_its_charge_until_unlink_is_proved() {
    use fast_gate_queue::{RunId, TreeState};

    if guard_off() {
        return;
    }
    let fx = RefusedStop::by_manager(Sample::new());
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
        EXEC_FIXTURE_MEMORY,
        "--run",
    ];
    let refused = s.run_env(
        &[args.as_slice(), &["refused", "--", "touch", "ran"]].concat(),
        &fx.env(),
    );
    assert_eq!(code(&refused), 3, "{}", stdout(&refused));
    assert!(
        s.dir.path().join("ran").exists(),
        "the workload exited normally\n{}",
        stdout(&refused)
    );
    assert!(
        stdout(&refused).contains("retirement was not proved"),
        "{}",
        stdout(&refused)
    );
    let id = RunId::new("refused").expect("run ID");
    assert_eq!(
        fx.assert_retirement_pending(&id).to_string(),
        width,
        "{}",
        stdout(&refused)
    );

    let next = [args.as_slice(), &["next", "--", "touch", "next-ran"]].concat();
    let blocked = s.run_env(&next, &fx.env());
    assert_eq!(code(&blocked), 3, "{}", stdout(&blocked));
    assert!(
        stdout(&blocked).contains(fast_gate_diag::codes::queue::WOULD_WAIT.id),
        "{}",
        stdout(&blocked)
    );
    assert!(
        !s.dir.path().join("next-ran").exists(),
        "{}",
        stdout(&blocked)
    );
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

    if guard_off() {
        return;
    }
    let fx = RefusedStop::new(Sample::new());
    let s = &fx.sample;
    std::fs::write(
        s.dir.path().join("fast-gate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"touch ready; exec sleep 60\"]\ntimeout = \"30s\"\n",
    ).expect("config");
    let out = interrupt_when_ready(
        s.command().args(["run", "t", "--json"]).envs(fx.env()),
        &s.dir.path().join("ready"),
    );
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
