use crate::common::interrupt::{RefusedStop, active_store, interrupt_at_barrier, scope_reads};
use crate::common::{EXEC_FIXTURE_MEMORY, Sample, code, guard_off, stdout, write_script};
use fastgate_fake_systemd::{Answer, Call, FakeSystemd, Rule, Value};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// systemd has its own time to make a slice, and that wait is none of the target's time: a target whose limit
/// is over by then still runs, and has work to do for a moment.
#[test]
fn a_target_slice_gets_the_time_of_systemd_and_not_of_the_target() {
    if guard_off() {
        return;
    }
    let s = sleeps_a_moment("3s");
    let target = |call: &Call| {
        let unit = call.first.as_deref().unwrap_or_default();
        let own = unit.rsplit('-').next().unwrap_or_default();
        own.starts_with('t') && own.ends_with(".slice")
    };
    let late = Rule::on("StartTransientUnit").and(target);
    let late = late.before(|_| std::thread::sleep(Duration::from_secs(4)));
    let bus = FakeSystemd::start(vec![late]).expect("fake systemd bus");
    let began = Instant::now();
    let out = s.run_env(&["run", "t", "--json"], &bus.env());
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(
        began.elapsed() > Duration::from_secs(4),
        "the slice was late"
    );
    let asked = bus.calls_to("StartTransientUnit");
    let asked = asked.iter().filter(|call| target(call)).count();
    assert_eq!(asked, 1, "the run asks once: {}", stdout(&out));
}

/// A systemd that does not answer holds no run for as long as its target may take: the lease's slice is
/// asked for with the time that any start gives systemd, which a stand-in for `busctl` writes down.
#[test]
fn a_leases_slice_is_not_asked_for_with_the_limit_of_the_target() {
    if guard_off() {
        return;
    }
    let s = sleeps_a_moment("10m");
    let dir = s.dir.path().join("bin");
    std::fs::create_dir(&dir).expect("shims");
    write_script(
        &dir.join("busctl"),
        r#"#!/bin/sh
case "$*" in *' StartTransientUnit '*) echo "$*" >> asked ;; esac
PATH="$FG_REAL_PATH" exec busctl "$@"
"#,
    );
    let real_path = std::env::var("PATH").expect("PATH");
    let path = format!("{}:{real_path}", dir.display());
    let env = [("PATH", path.as_str()), ("FG_REAL_PATH", &real_path)];
    let out = s.run_env(&["run", "t", "--json"], &env);
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    let asked = std::fs::read_to_string(s.dir.path().join("asked")).expect("the lease's slice");
    for call in asked.lines() {
        let mut words = call.split(' ');
        let time = words.find_map(|word| word.strip_prefix("--timeout=")?.strip_suffix("us"));
        let time = Duration::from_micros(time.expect("a time").parse().expect("a number"));
        let most = fastgate_exec::process::placing::PLACEMENT;
        assert!(time > most / 2 && time <= most, "{call}");
    }
}

/// A project with the target `t`, which may take `timeout`.
fn sleeps_a_moment(timeout: &str) -> Sample {
    let s = Sample::new();
    let config = format!(
        "[target.t]\nrunner = \"command\"\ncommand = [\"sleep\", \"0.3\"]\ntimeout = \"{timeout}\"\n"
    );
    crate::common::write_project(s.dir.path().join("fastgate.toml"), config).expect("config");
    s
}

#[test]
fn a_junit_target_waits_for_the_launcher_invocation_and_pins_its_command_locally() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    crate::common::write_project(
        s.dir.path().join("fastgate.toml"),
        r#"[target.t]
runner = "command"
command = ["sh", "-c", "test -f scope-verified && echo '<testsuite><testcase name=\"verified\" time=\"0.01\"/></testsuite>' > \"$FASTGATE_JUNIT\""]
junit = true
timeout = "30s"
"#,
    ).expect("config");
    let first = s.dir.path().join("first-scope-probe");
    let verified = s.dir.path().join("scope-verified");
    let command = s.dir.path().join("command-probe");
    let [hidden, shown, gated] = [&first, &verified, &command].map(Clone::clone);
    let touch = |path: &std::path::Path| std::fs::write(path, "").expect("mark the probe");
    // The launcher's scope has no invocation ID in the first answer, which asks for it twice.
    let asked = AtomicU32::new(0);
    let bus = FakeSystemd::start(vec![scope_reads().edit(move |call, scope| {
        let unit = call.path.rsplit('/').next().unwrap_or_default();
        if unit.starts_with('w') {
            touch(&gated);
        } else if unit.starts_with('l') && scope.invoked() {
            if asked.fetch_add(1, Ordering::Relaxed) < 2 {
                touch(&hidden);
                scope.set("InvocationID", &Value::Invocation(String::new()));
            } else {
                touch(&shown);
            }
        }
    })])
    .expect("fake systemd bus");
    let out = s.run_env(&["run", "t", "--json"], &bus.env());
    assert!(
        first.exists(),
        "the fixture suppressed the first invocation"
    );
    assert_eq!(code(&out), 0, "{}", stdout(&out));
    assert!(verified.exists());
    assert!(!command.exists(), "the gated command uses its pinned PID");
}

#[test]
fn a_spawned_launcher_with_an_expired_ownership_probe_keeps_its_claim() {
    if guard_off() {
        return;
    }
    let s = Sample::new();
    crate::common::write_project(
        s.dir.path().join("fastgate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"touch\", \"ran\"]\ntimeout = \"8s\"\n",
    )
    .expect("config");
    let bus = FakeSystemd::start(vec![scope_reads().answer(Answer::Hang)]).expect("fake bus");
    let began = Instant::now();
    let out = s.run_env(&["run", "t", "--json"], &bus.env());
    let wall = began.elapsed();
    assert_eq!(code(&out), 3, "{}", stdout(&out));
    assert!(
        wall < Duration::from_secs(16),
        "settlement renewed the budget: {wall:?}"
    );
    assert_eq!(
        bus.calls_to("Get")
            .iter()
            .filter(|call| call.path.ends_with("_2escope"))
            .filter(|call| call.property.as_deref() == Some("ControlGroupId"))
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
    let end = Instant::now() + Duration::from_secs(30);
    while claim.path().exists() && Instant::now() < end {
        store.cleanup();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!claim.path().exists(), "the sweep retired the claim");
}

#[test]
fn a_refused_empty_slice_keeps_its_charge_until_unlink_is_proved() {
    use fastgate_base::RunId;
    use fastgate_queue::TreeState;

    if guard_off() {
        return;
    }
    let fx = RefusedStop::by_manager(Sample::new());
    let s = &fx.sample;
    let width = crate::queue::reserve_caller_width(s);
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
        stdout(&blocked).contains(fastgate_diag::codes::queue::WOULD_WAIT.id),
        "{}",
        stdout(&blocked)
    );
    assert!(
        !s.dir.path().join("next-ran").exists(),
        "{}",
        stdout(&blocked)
    );
    let store = fx.store();
    let deadline = Instant::now() + Duration::from_secs(30);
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
    use fastgate_base::RunId;

    if guard_off() {
        return;
    }
    let fx = RefusedStop::new(Sample::new());
    let s = &fx.sample;
    crate::common::write_project(
        s.dir.path().join("fastgate.toml"),
        "[target.t]\nrunner = \"command\"\ncommand = [\"sh\", \"-c\", \"touch ready; exec sleep 60\"]\ntimeout = \"30s\"\n",
    ).expect("config");
    let mut asked = None;
    let out = interrupt_at_barrier(
        s.command().args(["run", "t", "--json"]).envs(fx.env()),
        &s.dir.path().join("ready"),
        || asked = Some(Instant::now()),
    );
    let took = asked.expect("the interrupt was sent").elapsed();
    assert_eq!(code(&out), 130, "{}", stdout(&out));
    // The launcher kills a run that takes its whole grace, before it can report and clean up.
    assert!(took < fastgate_queue::launch::GRACE, "{took:?}");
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
