//! `queue exec`: the width it passes down, what it reports, and the run's slice.

use super::*;
use crate::common::interrupt::RefusedStop;
use crate::common::{assert_json_exit, code, stderr, stdout};
use fastgate_queue::RunId;
use serde_json::Value;
use std::time::Duration;

#[test]
fn queue_exec_refuses_a_stale_project_file_before_admission() {
    const LEGACY_PROJECT_FILE: &str = "fast-gate.toml";
    let s = sample();
    let root = s.dir.path();
    std::fs::rename(root.join("fastgate.toml"), root.join(LEGACY_PROJECT_FILE))
        .expect("stale filename");
    let out = s.run(&[
        "queue",
        "exec",
        "--no-wait",
        "--memory",
        "64MiB",
        "--",
        "touch",
        "payload-ran",
    ]);
    assert_eq!(code(&out), 2, "{}", stderr(&out));
    assert!(stderr(&out).contains("Rename it to `fastgate.toml`"));
    assert!(!root.join("payload-ran").exists());
}

fn read_log(doc: &Value, output: &Value) -> String {
    let path = output
        .as_str()
        .unwrap_or_else(|| panic!("missing log path\n{doc}"));
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read the log ({e})\n{doc}"))
}

#[test]
fn an_interrupt_during_owned_setup_never_spawns_the_payload() {
    use crate::common::interrupt::interrupt_at_barrier;
    use fastgate_queue::{Store, TreeState};
    use std::os::unix::fs::PermissionsExt;

    if crate::common::guard_off() {
        return;
    }
    let s = sample();
    let root = s.dir.path();
    let shim = root.join("busctl");
    std::fs::write(
        &shim,
        r#"#!/bin/sh
case " $* " in
  *' StartTransientUnit '*)
    PATH="$FG_REAL_PATH" busctl "$@" || exit $?
    touch created
    for attempt in $(seq 1 300); do
      if [ -f release-create ]; then exit 0; fi
      sleep 0.02
    done
    exit 42 ;;
esac
PATH="$FG_REAL_PATH" exec busctl "$@"
"#,
    )
    .expect("write manager shim");
    std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o700)).expect("executable");
    let real = std::env::var("PATH").expect("PATH");
    let path = format!("{}:{real}", root.display());
    let out = interrupt_at_barrier(
        s.command()
            .args([
                "queue",
                "exec",
                "--json",
                "--edit",
                "--run",
                "setup-interrupt",
                "--memory",
                "64MiB",
                "--",
                "touch",
                "payload-ran",
            ])
            .env("PATH", path)
            .env("FG_REAL_PATH", real),
        &root.join("created"),
        || std::fs::write(root.join("release-create"), "").expect("release the manager response"),
    );
    assert_eq!(code(&out), 130, "{}{}", stdout(&out), stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("one report");
    assert_eq!(doc["exec"]["ended"], "not-run", "{doc}");
    assert!(!root.join("payload-ran").exists());
    let store = Store::at(&s.runtime().join("fastgate/queue")).expect("private queue");
    let run = RunId::new("setup-interrupt").expect("run ID");
    assert_eq!(store.tree(&run).expect("tree"), TreeState::Exited);
    assert!(
        !store
            .scan()
            .unwrap()
            .leases
            .iter()
            .any(|lease| lease.lease.run() == &run)
    );
}

const PENDING_SCOPE_RUN: &str = "pending-scope";
const PENDING_SCOPE_ARGS: &[&str] = &[
    "queue",
    "exec",
    "--json",
    "--edit",
    "--run",
    PENDING_SCOPE_RUN,
    "--memory",
    "64MiB",
];

fn pending_scope_args(wait: &[&'static str]) -> Vec<&'static str> {
    [
        PENDING_SCOPE_ARGS,
        wait,
        &["--", "touch", "scope-payload-ran"],
    ]
    .concat()
}

fn pending_scope() -> RefusedStop {
    use std::os::unix::fs::PermissionsExt;

    let fx = RefusedStop::new(sample());
    let shim = fx.sample.dir.path().join("systemctl");
    std::fs::write(
        &shim,
        r#"#!/bin/sh
case " $* " in
  *' -p ControlGroup -p ControlGroupId -p InvocationID -- '*.scope' ')
    if [ ! -f scope-probed ]; then
        printf '%s\n' "$SYSTEMD_BUS_TIMEOUT" > scope-first-budget
        touch scope-probed
    fi
    reply=$(PATH="$FG_REAL_PATH" systemctl "$@") || exit "$?"
    printf '%s\n' "$reply" | sed 's/^InvocationID=.*/InvocationID=/'
    exit $? ;;
esac
PATH="$FG_REAL_PATH" exec systemctl "$@"
"#,
    )
    .expect("write the invocation shim");
    std::fs::set_permissions(shim, std::fs::Permissions::from_mode(0o700)).expect("executable");
    fx
}

fn start_pending_scope(fx: &RefusedStop, wait: &[&'static str], extra: &[(&str, &str)]) -> Bg {
    let env = [fx.env().as_slice(), extra].concat();
    Bg::spawn(
        &fx.sample,
        &pending_scope_args(wait),
        &env,
        std::process::Stdio::null(),
        None,
    )
}

fn await_scope_probe(fx: &RefusedStop) {
    let ready = fx.sample.dir.path().join("scope-probed");
    let end = Instant::now() + Duration::from_secs(12);
    while !ready.exists() {
        assert!(Instant::now() < end, "the launcher never probed its scope");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn scope_probe_ack(fx: &RefusedStop, run: &RunId) -> String {
    let store = fx.store();
    let record = store
        .launch_record(run)
        .expect("launch lookup")
        .expect("record");
    let ack = store
        .root()
        .join("launch")
        .join(record.ack.expect("acknowledgement"));
    let end = Instant::now() + Duration::from_secs(4);
    loop {
        let text = std::fs::read_to_string(&ack).expect("read acknowledgement");
        if let Some(line) = text
            .lines()
            .find(|line| *line == "cancelled" || line.starts_with("failed "))
        {
            return line.to_owned();
        }
        assert!(Instant::now() < end, "scope polling did not finish: {text}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn assert_scope_probe_retired(fx: &RefusedStop, run: &RunId) {
    use fastgate_queue::TreeState;

    let store = fx.store();
    assert!(!fx.sample.dir.path().join("scope-payload-ran").exists());
    assert!(
        fx.assert_retirement_pending(run) > 0,
        "an unproved slice stays charged"
    );

    let end = Instant::now() + Duration::from_secs(5);
    while store.tree(run).expect("tree") != TreeState::Exited {
        assert!(
            Instant::now() < end,
            "the cleaner did not retire the owned slice"
        );
        store.cleanup();
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn the_opening_watchdog_stops_missing_scope_invocation_probes() {
    if crate::common::guard_off() {
        return;
    }
    let fx = pending_scope();
    let mut starter = start_pending_scope(&fx, &["--no-wait"], &[("FG_TEST_SHORT_OPENING", "1")]);
    await_scope_probe(&fx);
    let limit = std::fs::read_to_string(fx.sample.dir.path().join("scope-first-budget"))
        .expect("first manager call's deadline");
    let micros = limit
        .trim()
        .strip_suffix("us")
        .and_then(|value| value.parse::<u64>().ok());
    assert!(
        micros.is_some_and(|value| (1..=3_000_000).contains(&value)),
        "{limit}"
    );
    assert_eq!(starter.ends(Duration::from_secs(12)), Some(3));
    let run = RunId::new(PENDING_SCOPE_RUN).expect("run ID");
    let terminal = scope_probe_ack(&fx, &run);
    assert!(
        terminal == "cancelled" || terminal.contains("start deadline expired"),
        "{terminal}"
    );
    assert_scope_probe_retired(&fx, &run);
}

#[test]
fn a_cancel_mark_stops_missing_scope_invocation_probes() {
    if crate::common::guard_off() {
        return;
    }
    let fx = pending_scope();
    let mut starter = start_pending_scope(&fx, &[], &[]);
    await_scope_probe(&fx);
    let cancel = fx.sample.run(&["queue", "cancel", PENDING_SCOPE_RUN]);
    assert_eq!(code(&cancel), 0, "{}", stderr(&cancel));
    assert_eq!(starter.ends(Duration::from_secs(6)), Some(3));
    let run = RunId::new(PENDING_SCOPE_RUN).expect("run ID");
    assert_eq!(scope_probe_ack(&fx, &run), "cancelled");
    assert_scope_probe_retired(&fx, &run);
}

#[test]
fn foreground_interrupt_stops_missing_scope_invocation_probes() {
    use crate::common::interrupt::interrupt_when_ready;

    if crate::common::guard_off() {
        return;
    }
    let fx = pending_scope();
    let out = interrupt_when_ready(
        fx.sample
            .command()
            .args(pending_scope_args(&[]))
            .envs(fx.env()),
        &fx.sample.dir.path().join("scope-probed"),
    );
    assert_eq!(code(&out), 130, "{}", stdout(&out));
    let run = RunId::new(PENDING_SCOPE_RUN).expect("run ID");
    assert_eq!(scope_probe_ack(&fx, &run), "cancelled");
    assert_scope_probe_retired(&fx, &run);
}

#[test]
fn foreground_interrupt_stops_queue_exec_and_finishes_its_log() {
    use crate::common::interrupt::interrupt_when_ready;
    use fastgate_queue::{Store, TreeState};

    let s = sample();
    let out = interrupt_when_ready(
        s.command().args([
            "queue",
            "exec",
            "--json",
            "--edit",
            "--run",
            "interrupt",
            "--memory",
            EXEC_FIXTURE_MEMORY,
            "--",
            "sh",
            "-c",
            "echo before-interrupt; touch ready; exec sleep 60",
        ]),
        &s.dir.path().join("ready"),
    );
    let doc = assert_json_exit(&out, 130);
    assert!(stderr(&out).is_empty(), "{doc}\n{}", stderr(&out));
    assert_eq!(doc["ok"], false, "{doc}");
    assert_eq!(doc["exec"]["ended"], "cancelled", "{doc}");
    let text = read_log(&doc, &doc["exec"]["output"]);
    assert_eq!(text, "before-interrupt\n", "{doc}");
    conforms(&s, &["queue", "exec"], &doc);
    let store = Store::at(&s.runtime().join("fastgate/queue")).expect("private queue");
    let run = RunId::new("interrupt").expect("run ID");
    assert_eq!(
        store.tree(&run).expect("tree verdict"),
        TreeState::Exited,
        "{doc}"
    );
}

#[test]
fn foreground_interrupt_keeps_a_refused_queue_exec_charged() {
    use crate::common::interrupt::interrupt_when_ready;

    if crate::common::guard_off() {
        return;
    }
    let fx = RefusedStop::new(sample());
    let s = &fx.sample;
    let out = interrupt_when_ready(
        s.command()
            .args([
                "queue",
                "exec",
                "--json",
                "--edit",
                "--run",
                "interrupt-refused",
                "--memory",
                EXEC_FIXTURE_MEMORY,
                "--",
                "sh",
                "-c",
                "echo before-refusal; touch ready; exec sleep 60",
            ])
            .envs(fx.env()),
        &s.dir.path().join("ready"),
    );
    let doc = assert_json_exit(&out, 130);
    assert_eq!(doc["ok"], false, "{doc}");
    assert!(stdout(&out).contains("retirement was not proved"), "{doc}");
    let text = read_log(&doc, &doc["output"]);
    assert_eq!(text, "before-refusal\n", "{doc}");
    conforms(s, &["queue", "exec"], &doc);
    let run = RunId::new("interrupt-refused").expect("run ID");
    assert!(fx.assert_retirement_pending(&run) > 0, "{doc}");
}

#[test]
fn interrupting_an_inherited_exec_spares_its_enclosing_run() {
    let s = sample();
    let helper = std::env::current_exe().expect("queue test binary");
    let out = s.run_env(
        &[
            "queue",
            "exec",
            "--edit",
            "--memory",
            "64MiB",
            "--",
            helper.to_str().expect("test binary path"),
            "--exact",
            "queue::exec::inherited_interrupt_child",
            "--nocapture",
        ],
        &[("FG_TEST_INHERITED_INTERRUPT", "1")],
    );
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert!(s.dir.path().join("enclosing-finished").exists());
}

#[test]
fn inherited_interrupt_child() {
    if std::env::var_os("FG_TEST_INHERITED_INTERRUPT").is_none() {
        return;
    }
    // This helper runs inside the enclosing lease and is the foreground child's parent.
    let mut command = Command::new(env!("CARGO_BIN_EXE_fastgate"));
    command.args([
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
        "sh",
        "-c",
        "touch nested-ready; exec sleep 60",
    ]);
    let out = crate::common::interrupt::interrupt_when_ready(
        &mut command,
        std::path::Path::new("nested-ready"),
    );
    let doc = assert_json_exit(&out, 130);
    assert_eq!(doc["exit_code"], 130, "{doc}");
    assert_eq!(doc["exec"]["ended"], "cancelled", "{doc}");
    std::fs::write("enclosing-finished", "").expect("enclosing process survived");
}

#[test]
fn a_waiting_exec_under_an_explicit_lease_keeps_one_cutoff() {
    let s = sample();
    let helper = std::env::current_exe().expect("queue test binary");
    let out = s.run_env(
        &[
            "queue",
            "exec",
            "--edit",
            "--run",
            "shared",
            "--memory",
            "64MiB",
            "--",
            helper.to_str().expect("test binary path"),
            "--exact",
            "queue::exec::explicit_exec_cutoff_child",
            "--nocapture",
        ],
        &[("FG_TEST_EXPLICIT_EXEC_CUTOFF", "1")],
    );
    assert_eq!(code(&out), 0, "{}{}", stdout(&out), stderr(&out));
    assert!(s.dir.path().join("checked-cutoff").is_file());
}

#[test]
fn explicit_exec_cutoff_child() {
    if std::env::var_os("FG_TEST_EXPLICIT_EXEC_CUTOFF").is_none() {
        return;
    }
    use fastgate_queue::launch::StartWait;
    use fastgate_queue::{Ask, Class, Limits, Priority, Queue, Request, Store, Wait};

    let home = fastgate_store::Home::open(&fastgate_store::locate().unwrap()).unwrap();
    let store = Store::open(&home).unwrap();
    let mut queue = Queue::new(
        store.clone(),
        Limits::from_config(&Default::default()).unwrap(),
    );
    assert_eq!(
        queue.prepare_exec(true, Duration::from_secs(1)).unwrap(),
        (Wait::No, StartWait::No)
    );
    assert!(
        queue.child_memory_budget().is_none(),
        "an explicit share takes no child debit"
    );
    let parent = queue
        .enclosing()
        .unwrap()
        .expect("explicit enclosing lease");
    assert_eq!(parent.run().as_str(), "shared");
    let who = &parent.record().ticket.who;
    let req = Request {
        run: RunId::new("waiting-inner").unwrap(),
        project: who.project.clone(),
        worktree: who.worktree.clone(),
        target: "waiting-inner".into(),
        class: Class::Edit,
        priority: Priority::Normal,
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory: 32 << 20,
            temp: None,
            locks: Default::default(),
            slots: Default::default(),
            alone: false,
        },
        cap: parent.record().ticket.cap,
        expected_ms: None,
        memory_estimate: None,
        checkout_cap: parent.record().ticket.checkout_cap,
    };
    let (Wait::Until(deadline), StartWait::Until(cutoff)) = queue
        .prepare_exec(false, Duration::from_millis(300))
        .unwrap()
    else {
        panic!("the inner command needs bounded admission and startup");
    };
    // Hold the real private admission lock until the inner command's own deadline ends.
    let blocked = store.admission().unwrap();
    let fault = queue
        .admit(req, Wait::Until(deadline), &mut |_| {})
        .unwrap_err();
    assert!(
        fault.cause.contains("admission deadline expired"),
        "{}",
        fault.cause
    );
    assert!(cutoff.expired(), "startup must not get a fresh budget");
    blocked.release().unwrap();
    std::fs::write("checked-cutoff", "").unwrap();
}

#[test]
fn exec_passes_the_lease_width_down() {
    let s = sample();
    let width = waiter_width();
    let line = "echo $CARGO_BUILD_JOBS $RUST_TEST_THREADS $FASTGATE_LEASE_THREADS $FASTGATE_LEASE";
    let out = s.run_env(
        &[
            "queue",
            "exec",
            "--json",
            "--edit",
            "--run",
            "w",
            "--threads",
            &width,
            "--memory",
            EXEC_FIXTURE_MEMORY,
            "--",
            "sh",
            "-c",
            line,
        ],
        &[("CARGO_BUILD_JOBS", "99"), ("RUST_TEST_THREADS", "99")],
    );
    let doc = assert_json_exit(&out, 0);
    let text = read_log(&doc, &doc["exec"]["output"]);
    assert!(
        text.starts_with(&format!("{width} {width} {width} w\n")),
        "{text}\n{doc}"
    );
}

#[test]
fn exec_shows_what_its_run_measured_and_the_next_run_keeps_its_declared_ask() {
    let s = sample();
    // Long enough to be sampled: a run that ends before its first sample is not measured.
    let first = [
        "queue", "exec", "--json", "--edit", "--target", "m", "--", "sleep", "0.3",
    ];
    let run = |args: &[&str]| -> (Value, std::process::Output) {
        let out = s.run(args);
        let doc = serde_json::from_slice(&out.stdout).expect("one JSON document");
        (doc, out)
    };
    let (doc, out) = run(&first);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert_eq!(doc["exec"]["memory"], 1u64 << 30, "a GiB per thread");
    assert!(
        doc["exec"]["measured"]["peak"].is_u64(),
        "the run was measured"
    );
    let (doc, _) = run(&first);
    assert_eq!(
        doc["exec"]["memory"],
        1u64 << 30,
        "a command may move its work out of the scope, so its peak never becomes an ask"
    );
}

#[test]
fn json_output_stays_one_document_and_the_commands_output_goes_to_its_log() {
    let s = sample();
    // Give the launcher room under load so this fixture exercises output routing.
    let out = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        "32MiB",
        "--",
        "sh",
        "-c",
        "echo to-out; echo to-err >&2",
    ]);
    assert_eq!(code(&out), 0, "{}\n{}", stdout(&out), stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("stdout is one document");
    conforms(&s, &["queue", "exec"], &doc);
    assert!(!stderr(&out).contains("to-err"), "{}", stderr(&out));
    let log = doc["exec"]["output"].as_str().expect("the log's path");
    assert!(std::path::Path::new(log).starts_with(s.home.path().join("fastgate/logs")));
    let text = std::fs::read_to_string(log).expect("the log");
    assert!(text.contains("to-out") && text.contains("to-err"), "{text}");
}

#[test]
fn each_json_run_gets_a_log_of_its_own_with_a_repeated_id_and_inside_a_json_run() {
    let s = sample();
    let bin = env!("CARGO_BIN_EXE_fastgate");
    // The log fixture runs another coordinator and its probe workers inside the scope.
    let memory = "32MiB";
    let args = [
        "queue", "exec", "--json", "--edit", "--run", "again", "--memory", memory, "--",
    ];
    let log = |out: &std::process::Output| -> String {
        let doc: Value = serde_json::Deserializer::from_slice(&out.stdout)
            .into_iter()
            .last()
            .expect("a document")
            .expect("JSON");
        doc["exec"]["output"]
            .as_str()
            .expect("the log's path")
            .to_owned()
    };
    let first = s.run(&[&args[..], &["true"]].concat());
    assert_eq!(code(&first), 0, "{}", stderr(&first));
    let second = s.run(&[&args[..], &["true"]].concat());
    assert_eq!(code(&second), 0, "the same ID again: {}", stderr(&second));
    assert_ne!(log(&first), log(&second));
    // A run inside it has its ID, and writes its own document to the outer run's log.
    let nested = s.run(
        &[
            &args[..],
            &[
                bin, "queue", "exec", "--json", "--memory", memory, "--", "true",
            ],
        ]
        .concat(),
    );
    assert_eq!(code(&nested), 0, "{}{}", stderr(&nested), stdout(&nested));
    let outer_log = std::fs::read_to_string(log(&nested)).expect("the outer log");
    let inner: Value = serde_json::from_str(&outer_log).expect("the inner run's document");
    assert_eq!(inner["exec"]["run"], "again");
    assert_ne!(
        inner["exec"]["output"].as_str(),
        Some(log(&nested).as_str())
    );
}

#[test]
fn a_program_that_cannot_start_and_a_commands_own_exit_3_are_could_not_run() {
    let s = sample();
    let args = [
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
    ];
    let out = s.run(&[args.as_slice(), &["/no/such/program"]].concat());
    let doc = assert_json_exit(&out, 3);
    assert!(stdout(&out).contains("FG8011"), "{doc}");
    let out = s.run(&[args.as_slice(), &["sh", "-c", "exit 3"]].concat());
    let doc = assert_json_exit(&out, 3);
    assert_eq!(doc["exec"]["exit_code"], 3, "{doc}");
    let out = s.run(&[args.as_slice(), &["sh", "-c", "exit 127"]].concat());
    let doc = assert_json_exit(&out, 1);
    assert_eq!(doc["exec"]["exit_code"], 127, "{doc}");
}

#[test]
fn a_run_inside_a_lease_takes_no_second_share() {
    let s = sample();
    let bin = env!("CARGO_BIN_EXE_fastgate");
    // Give both CLI processes room to start. This fixture measures lease inheritance.
    let out = s.run(&[
        "queue", "exec", "--edit", "--run", "outer", "--memory", "64MiB", "--", bin, "queue",
        "exec", "--json", "--run", "inner", "--memory", "64MiB", "--", "true",
    ]);
    assert_eq!(code(&out), 0, "{}\n{}", stderr(&out), stdout(&out));
    let inner: Value = serde_json::Deserializer::from_slice(&out.stdout)
        .into_iter()
        .next()
        .expect("the inner run printed a document")
        .expect("JSON");
    assert_eq!(
        inner["exec"]["run"], "outer",
        "the inner run is the outer run's lease"
    );
    assert!(inner["exec"]["measured"].is_null());
    assert!(stdout(&out).contains("run outer ran"), "{}", stdout(&out));
}

#[test]
fn a_killed_runs_slice_is_stopped_when_its_lease_is_reclaimed() {
    let s = sample();
    let mut full = fill(&s);
    // Crash a supervised run with an owned slice. Pending creation has its own recovery tests.
    launched(&s, "full");
    let record = s.runtime().join("fastgate/queue/v4/leases/full.run");
    let doc: Value =
        serde_json::from_slice(&std::fs::read(&record).expect("the launch record")).expect("JSON");
    assert_eq!(doc["slice_ownership"]["kind"], "owned");
    let slice = std::path::PathBuf::from(doc["slice_dir"].as_str().expect("the run's slice"));
    assert!(slice.exists(), "{}", slice.display());
    full.crash();
    assert!(
        slice.exists(),
        "the crash left its registered slice for recovery"
    );
    // The next ask needs room in the full budget. Admission cannot grant it until retirement
    // releases the old charge.
    let out = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--threads",
        &waiter_width(),
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
        "true",
    ]);
    let doc = assert_json_exit(&out, 0);
    let end = Instant::now() + Duration::from_secs(3);
    while slice.exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !slice.exists(),
        "the dead run's slice is gone: {}\n{doc}",
        slice.display()
    );
    settles(&s, 0, 0);
}

#[test]
fn a_repository_with_no_config_is_a_project_too() {
    let s = sample();
    std::fs::remove_file(s.dir.path().join("fastgate.toml")).expect("remove the config");
    let out = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
        "true",
    ]);
    let doc = assert_json_exit(&out, 0);
    assert!(
        !doc["exec"]["project"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "{doc}"
    );
}

#[test]
fn a_caller_on_one_cpu_gets_one_thread_and_the_machine_stays_whole() {
    let s = sample();
    let pinned = || {
        let mut command = std::process::Command::new("taskset");
        command
            .args(["-c", "0", env!("CARGO_BIN_EXE_fastgate")])
            .current_dir(s.dir.path())
            .env("HOME", s.home.path())
            .env("FASTGATE_HOME", s.home.path().join("fastgate"))
            .env("XDG_RUNTIME_DIR", s.runtime())
            .env("FASTGATE_PRIVATE_QUEUE", "1");
        command
    };
    // Only the display assertion compares against the live machine.
    let out = pinned()
        .env("FG_TEST_LIVE_MACHINE", "1")
        .args(["queue", "--json"])
        .output()
        .expect("taskset runs");
    let doc = assert_json_exit(&out, 0);
    let host = std::fs::read_to_string("/proc/stat")
        .expect("stat")
        .lines()
        .filter(|l| l.starts_with("cpu") && l.as_bytes().get(3).is_some_and(u8::is_ascii_digit))
        .count();
    assert_eq!(
        doc["queue"]["machine"]["threads"], host,
        "every caller sees the same machine\n{doc}"
    );
    let exec = |args: &[&str]| pinned().args(args).output().expect("taskset runs");
    let out = exec(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--threads",
        "1-8",
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
        "true",
    ]);
    let doc = assert_json_exit(&out, 0);
    assert_eq!(
        doc["exec"]["threads"], 1,
        "the caller may run on one CPU\n{doc}"
    );
    let out = exec(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--threads",
        "2",
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
        "true",
    ]);
    let doc = assert_json_exit(&out, 2);
    assert!(stdout(&out).contains("FG8006"), "{doc}");
}

#[test]
fn queue_exec_keeps_command_arguments_and_printed_credentials_out_of_retained_logs() {
    let s = sample();
    let secret = "sensitive-queue-test-42";
    let out = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        "64MiB",
        "--",
        "sh",
        "-c",
        "printf 'received: %s\\n' \"$2\"",
        "label",
        "--token",
        secret,
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["exec"]["output"].as_str().expect("log");
    let text = std::fs::read_to_string(log).expect("captured output");
    assert_eq!(text, "received: [redacted]\n");

    let bin = env!("CARGO_BIN_EXE_fastgate");
    let out = s.run(&[
        "queue", "exec", "--json", "--edit", "--memory", "64MiB", "--", bin, "queue", "exec",
        "--edit", "--memory", "64MiB", "--", "sh", "-c", "exit 4", "label", secret,
    ]);
    assert_eq!(code(&out), 1, "{}", stderr(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["exec"]["output"].as_str().expect("nested log");
    let text = std::fs::read_to_string(log).expect("nested output");
    assert!(
        !text.contains(secret),
        "argument unexpectedly appeared in nested output"
    );
    assert!(text.contains("sh"), "the nested command must run: {text:?}");
}

#[test]
fn passwords_shaped_like_credential_headers_are_masked_in_the_retained_log() {
    let s = sample();
    let out = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        "64MiB",
        "--",
        "sh",
        "-c",
        r#"printf 'joined: %s\nseparate: %s\nlabel: %s\nheader: %s\nprogress=%s\n' "${1#*=}" "$3" "${4#*=}" "${5#*: }" "$6""#,
        "echo-passwords",
        "--password=token:",
        "--password",
        "secret:",
        "--db:password=synthetic-colon-label",
        "--token: synthetic-dashed-header",
        "complete",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["exec"]["output"].as_str().expect("log path");
    let text = std::fs::read_to_string(log).expect("output");
    assert_eq!(
        text,
        "joined: [redacted]\nseparate: [redacted]\nlabel: [redacted]\nheader: [redacted]\nprogress=complete\n"
    );
}

#[test]
fn a_nested_plain_exec_filters_a_credential_only_it_knows() {
    let s = sample();
    let bin = env!("CARGO_BIN_EXE_fastgate");
    let script = r#"AUTH_TOKEN=fixture-nested-only exec "$1" queue exec --edit --memory 64MiB -- sh -c 'printf "inner: %s\n" "$AUTH_TOKEN"'"#;
    let out = s.run(&[
        "queue", "exec", "--json", "--edit", "--memory", "64MiB", "--", "sh", "-c", script,
        "nested", bin,
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let path = doc["exec"]["output"].as_str().expect("log");
    let text = std::fs::read_to_string(path).expect("output");
    assert!(text.contains("inner: [redacted]"), "{text:?}");
    assert!(!text.contains("fixture-nested-only"));
}

#[test]
fn a_labelled_authorization_argument_is_redacted_before_retention() {
    let s = sample();
    let out = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        "64MiB",
        "--",
        "sh",
        "-c",
        r#"printf '%s\n' "$1"; printf '%s\n' "${1##* }""#,
        "echo-header",
        "Authorization: Bearer synthetic-bearer==",
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let path = doc["exec"]["output"].as_str().expect("log");
    let text = std::fs::read_to_string(path).expect("output");
    assert_eq!(text, "Authorization: Bearer [redacted]\n[redacted]\n");
}

#[test]
fn a_nested_secret_stays_redacted_across_stdout_and_stderr() {
    let s = sample();
    let bin = env!("CARGO_BIN_EXE_fastgate");
    let script = r#"AUTH_TOKEN=fixture-nested-only exec "$1" queue exec --edit --memory 64MiB -- sh -c 'printf "inner: fixture-nested-"; printf "only\n" >&2'"#;
    let out = s.run(&[
        "queue", "exec", "--json", "--edit", "--memory", "64MiB", "--", "sh", "-c", script,
        "nested", bin,
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let path = doc["exec"]["output"].as_str().expect("log");
    let text = std::fs::read_to_string(path).expect("output");
    assert!(text.contains("inner: [redacted]"), "{text:?}");
    assert!(!text.contains("fixture-nested-"));
}

fn assert_authorization_header_values_are_masked(prefix: &str) {
    let s = sample();
    let script = r#"token=${1#*token=}; token=${token%%,*}
        note=${1#*note=\"}; note=${note%%\"*}
        third=${1##*third=}
        padded=${2##* }
        printf 'key: %s\n' "$token" "$note" "$third" "$padded"
        printf 'progress=complete\n'"#;
    let token = r#"Authorization: Token token=synthetic-bare, note="synthetic quoted, token", third=synthetic-third"#;
    let padded = "Authorization: Bearer synthetic-padded-token==";
    let token = format!("{prefix}{token}");
    let padded = format!("{prefix}{padded}");
    let out = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        "64MiB",
        "--",
        "sh",
        "-c",
        script,
        "echo-token",
        &token,
        &padded,
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["exec"]["output"].as_str().expect("log path");
    let text = std::fs::read_to_string(log).expect("output");
    assert_eq!(
        text,
        "key: [redacted]\nkey: [redacted]\nkey: [redacted]\nkey: [redacted]\nprogress=complete\n",
        "header prefix: {prefix:?}",
    );
}

#[test]
fn separate_authorization_header_values_are_masked() {
    assert_authorization_header_values_are_masked("");
}

#[test]
fn joined_authorization_header_values_are_masked() {
    assert_authorization_header_values_are_masked("--header=");
}

#[test]
fn a_nested_secret_is_filtered_before_both_streams_enter_the_same_pipe() {
    let s = sample();
    let bin = env!("CARGO_BIN_EXE_fastgate");
    let script = r#"AUTH_TOKEN=synthetic-pipe-only "$1" queue exec --edit --memory 64MiB -- sh -c 'printf "piped: synthetic-pipe-"; printf "only\n" >&2' 2>&1 | cat"#;
    let out = s.run(&[
        "queue", "exec", "--json", "--edit", "--memory", "64MiB", "--", "sh", "-c", script,
        "nested", bin,
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let doc: Value = serde_json::from_slice(&out.stdout).expect("JSON");
    let log = doc["exec"]["output"].as_str().expect("log path");
    let text = std::fs::read_to_string(log).expect("output");
    assert!(text.contains("piped: [redacted]"), "{text:?}");
    assert!(!text.contains("synthetic-pipe-"), "{text:?}");
}

#[test]
fn queue_exec_uses_an_explicit_projects_identity_and_clamps_its_shares_once() {
    let sample = crate::common::Sample::new();
    let project = sample.dir.path().join("alt");
    std::fs::create_dir(&project).expect("project");
    std::fs::write(
        project.join("named.toml"),
        "[project]\nid = \"explicit-test\"\n[share]\ncpu = \"99999\"\nmemory = \"999TiB\"\n",
    )
    .expect("named project");
    std::fs::write(
        project.join("fastgate.local.toml"),
        "[share]\ncpu = \"99999\"\nmemory = \"999TiB\"\n",
    )
    .expect("local project");
    let output = sample.run(&[
        "queue",
        "exec",
        "--json",
        "--config",
        "alt/named.toml",
        "--edit",
        "--threads",
        "1",
        "--memory",
        "64MiB",
        "--",
        "true",
    ]);
    let doc: Value = serde_json::from_slice(&output.stdout).expect("queue execution JSON");
    assert_eq!(code(&output), 0, "{doc:#}");
    assert_eq!(doc["exec"]["project"], "explicit-test");
    let warnings = doc["diagnostics"].as_array().expect("diagnostics");
    assert_eq!(warnings.iter().filter(|d| d["code"] == "FG8026").count(), 1);
}

#[test]
fn a_nested_run_names_the_project_mismatch_and_says_how_to_fix_it() {
    let s = sample();
    let root = s.dir.path();
    let outer_config = "[project]\nid = 'outer-project'\n";
    std::fs::write(root.join("fastgate.toml"), outer_config).expect("outer project config");
    std::fs::write(
        root.join("inner.toml"),
        "[project]\nid = 'inner-project'\n[target.job]\nrunner = 'command'\ncommand = ['touch', 'ran']\n",
    )
    .expect("inner project config");
    let output = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        "64MiB",
        "--",
        env!("CARGO_BIN_EXE_fastgate"),
        "run",
        "--json",
        "--config",
        "inner.toml",
        "job",
    ]);
    let outer: Value = serde_json::from_slice(&output.stdout).expect("outer execution JSON");
    let log = std::fs::read_to_string(outer["exec"]["output"].as_str().expect("log path"))
        .expect("inner report");
    let inner: Value = serde_json::from_str(&log).expect("inner execution JSON");
    assert_eq!(code(&output), 1, "{outer:#}");
    assert_eq!(outer["exec"]["exit_code"], 2, "{outer:#}");
    assert_eq!(inner["diagnostics"][0]["code"], "FG8029", "{inner:#}");
    let cause = inner["diagnostics"][0]["cause"].as_str().unwrap();
    assert!(cause.contains("nested project `inner-project`"), "{cause}");
    assert!(cause.contains("project `outer-project`"), "{cause}");
    assert!(cause.contains("use the same project config"), "{cause}");
    assert!(!root.join("ran").exists());
}

#[test]
fn an_inner_exec_cannot_spend_an_enclosing_lease_in_another_checkout() {
    assert_checkout_boundary("shared-name");
}

#[test]
fn the_checkout_boundary_takes_priority_over_a_nested_project_mismatch() {
    assert_checkout_boundary("different-name");
}

fn assert_checkout_boundary(inner_project: &str) {
    let s = sample();
    let root = s.dir.path();
    std::fs::create_dir(root.join("other")).expect("other checkout");
    crate::common::git(&root.join("other"), &["init", "-q"]);
    std::fs::write(
        root.join("fastgate.toml"),
        "[project]\nid = \"shared-name\"\n",
    )
    .expect("outer config");
    std::fs::write(
        root.join("other/fastgate.toml"),
        format!("[project]\nid = '{inner_project}'\n[share]\ncpu = '1'\n"),
    )
    .expect("inner config");
    let output = s.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        "64MiB",
        "--",
        env!("CARGO_BIN_EXE_fastgate"),
        "queue",
        "exec",
        "--json",
        "--edit",
        "--config",
        "other/fastgate.toml",
        "--memory",
        "64MiB",
        "--",
        "touch",
        "ran",
    ]);
    let doc: Value = serde_json::from_slice(&output.stdout).expect("outer execution JSON");
    let log = std::fs::read_to_string(doc["exec"]["output"].as_str().expect("log path"))
        .expect("inner report");
    assert_eq!(code(&output), 1, "{doc:#}\n{log}");
    assert_eq!(doc["exec"]["exit_code"], 2, "{doc:#}\n{log}");
    let inner: Value = serde_json::from_str(&log).expect("inner execution JSON");
    assert_eq!(inner["diagnostics"][0]["code"], "FG8019", "{log}");
    assert!(log.contains("checkout boundary"), "{log}");
    assert!(!root.join("ran").exists());
}

#[test]
fn a_run_gets_a_private_tmpdir_that_is_measured_and_removed() {
    let s = super::sample();
    let out = s.run(&[
        "queue", "exec", "--edit", "--memory", "64MiB", "--json", "--", "sh", "-c",
        r#"printf '%s\n' "$TMPDIR" > temp-location; dd if=/dev/zero of="$TMPDIR/work" bs=1M count=2 status=none"#,
    ]);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{text}");
    let result: serde_json::Value = serde_json::from_str(&text).expect("report");
    assert_eq!(
        result["exec"]["tmpfs"]["tmpdir_peak_bytes"],
        2 << 20,
        "{result}"
    );
    let path = std::fs::read_to_string(s.dir.path().join("temp-location")).expect("directory used");
    let path = std::path::Path::new(path.trim());
    assert!(path.starts_with("/tmp"));
    assert!(!path.exists(), "{path:?} survived retirement");
}

#[test]
fn an_opt_in_tmpfs_stages_logs_and_publishes_them_to_the_home() {
    let s = super::sample();
    let ram = s.runtime();
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        r#"
[target.stage]
runner = "command"
command = ["sh", "-ec", 'test -n "$(ls -A "$FG_TEMP_CONTROL/logs")"; echo "$TMPDIR" > temp-location; echo staged-log']
"#,
    )
    .expect("tmpfs fixture");
    let out = s
        .command()
        .env("FASTGATE_TMPFS_DIR", &ram)
        .args(["run", "--json", "stage"])
        .output()
        .expect("run");
    let doc = assert_json_exit(&out, 0);
    let live = std::fs::read_to_string(s.dir.path().join("temp-location")).expect("TMPDIR used");
    let live = std::path::Path::new(live.trim());
    assert!(live.starts_with(&ram) && !live.exists(), "{live:?}");
    let log = std::path::Path::new(doc["targets"][0]["log"].as_str().expect("target log"));
    assert!(
        log.starts_with(s.home.path().join("fastgate/logs")),
        "{log:?}"
    );
    assert!(
        std::fs::read_to_string(log)
            .expect("published log")
            .contains("staged-log")
    );
}

#[test]
fn a_capped_run_reports_the_mode_and_retires_before_natural_exit() {
    let s = crate::common::Sample::on_disk();
    std::fs::write(
        s.dir.path().join("fastgate.toml"),
        r#"
[target.write]
runner = "command"
command = ["sh", "-ec", "dd if=/dev/zero of=writes bs=1048576 count=16 conv=fsync status=none; sleep 10; touch natural-exit"]
"#,
    )
    .expect("ext4 write fixture");
    let out = s.run(&["run", "--json", "--write-cap", "8388608", "write"]);
    let doc = assert_json_exit(&out, 3);
    assert!(
        matches!(doc["write_cap"].as_str(), Some("sampled" | "enforced")),
        "{doc}"
    );
    assert!(
        doc["diagnostics"]
            .to_string()
            .contains("write cap exceeded"),
        "{doc}"
    );
    assert!(!s.dir.path().join("natural-exit").exists());
}

#[test]
fn an_unreadable_tmpdir_subtree_preserves_the_command_verdict() {
    let s = super::sample();
    let out = s.run(&[
        "queue",
        "exec",
        "--edit",
        "--memory",
        "64MiB",
        "--json",
        "--",
        "sh",
        "-ec",
        r#"printf '%s\n' "$TMPDIR" > temp-location
           mkdir -m 000 "$TMPDIR/private""#,
    ]);
    let text = stdout(&out);
    assert!(out.status.success(), "{text}");
    let result: Value = serde_json::from_str(&text).expect("report");
    assert_eq!(result["exec"]["exit_code"], 0, "{result}");
    let tmpfs = &result["exec"]["tmpfs"];
    let path = std::fs::read_to_string(s.dir.path().join("temp-location")).expect("directory used");
    let root = path.trim();
    let note = &tmpfs["unmeasured"][0];
    assert_eq!(note["kind"], "tmpdir", "{result}");
    assert_eq!(note["root"], root, "{result}");
    assert_eq!(
        note["first_unreadable_path"],
        format!("{root}/private"),
        "{result}"
    );
    let charged = note["charged_bytes"].as_u64().expect("memory charge");
    assert!(
        charged >= tmpfs["tmpdir_limit_bytes"].as_u64().expect("cap"),
        "{result}"
    );
    assert!(
        !std::path::Path::new(root).exists(),
        "{root} survived retirement"
    );
}

#[test]
fn a_tmpdir_over_its_cap_cannot_pass_even_if_the_command_exits_zero() {
    let s = super::sample();
    // The TMPDIR cap is one quarter of the 32 MiB run grant.
    let out = s.run(&[
        "queue",
        "exec",
        "--edit",
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--json",
        "--",
        "sh",
        "-c",
        r#"dd if=/dev/zero of="$TMPDIR/work" bs=1M count=9 status=none"#,
    ]);
    let result = assert_json_exit(&out, 3);
    assert_eq!(result["exec"]["ended"], "retired", "{result}");
    assert!(
        stdout(&out).contains("TMPDIR memory cap exceeded"),
        "{result}"
    );
    let tmpfs = &result["exec"]["tmpfs"];
    let peak = tmpfs["tmpdir_peak_bytes"].as_u64();
    let limit = tmpfs["tmpdir_limit_bytes"].as_u64();
    assert!(
        peak.zip(limit).is_some_and(|(peak, limit)| peak > limit),
        "{result}"
    );
}

#[test]
fn inherited_exec_checks_the_enclosing_reserve_again_before_spawning() {
    use std::io::{BufRead, BufReader, Write};

    let s = sample();
    let mut outer = s.command()
        .args(["queue", "exec", "--edit", "--run", "parent-reserve", "--memory", "64MiB", "--",
            "sh", "-c", r#"echo ready; read go || exit 4; exec "$1" queue exec --no-wait --memory 64MiB -- touch nested-started"#,
            "fixture", env!("CARGO_BIN_EXE_fastgate")])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped())
        .spawn().expect("outer run");
    let mut stdout_pipe = BufReader::new(outer.stdout.take().expect("stdout"));
    let mut ready = String::new();
    stdout_pipe.read_line(&mut ready).expect("ready");
    assert_eq!(ready, "ready\n");

    // Only this private fixture changes. The enclosing run can stay active while no new
    // command can fit its reserve. Its copy of the hard floor stays below available memory.
    let root = s.runtime().join("fastgate/queue/v4");
    let store = fastgate_queue::Store::at(root.parent().expect("queue")).expect("store");
    let a = store.admission().expect("admission lock");
    let path = root.join("leases/parent-reserve.json");
    let mut doc: Value =
        serde_json::from_slice(&std::fs::read(&path).expect("lease")).expect("JSON");
    doc["kept"]["memory"] = Value::from(u64::MAX);
    std::fs::write(path, serde_json::to_vec(&doc).expect("encoded lease")).expect("change reserve");
    a.release().expect("release admission");
    let (why, out) = s.json(&["queue", "why", "parent-reserve"]);
    assert_eq!(code(&out), 0, "{why}");
    assert!(
        why["why"][0]["memory_start_block"]
            .as_str()
            .is_some_and(|why| why.contains("below the reserve")),
        "{why}"
    );
    writeln!(outer.stdin.take().expect("stdin"), "go").expect("release the nested command");
    let out = outer.wait_with_output().expect("wait");
    assert_eq!(code(&out), 3, "{}", stderr(&out));
    assert!(
        stderr(&out).contains("below the reserve"),
        "{}",
        stderr(&out)
    );
    assert!(!s.dir.path().join("nested-started").exists());
}

#[test]
fn a_successful_run_needs_the_scope_policy_at_start_and_can_finish_with_a_plain_slice() {
    let s = sample();
    let script = OWNED_EXEC_SCOPE.to_owned()
        + r#"
test "$(cat "$own/memory.oom.group")" = 1
test "$(cat "$group/memory.oom.group")" = 0
"#;
    let out = s.run(&[
        "queue", "exec", "--edit", "--memory", "64MiB", "--", "sh", "-ec", &script,
    ]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
}
