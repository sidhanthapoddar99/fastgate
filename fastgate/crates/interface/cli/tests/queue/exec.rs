//! `queue exec`: the width it passes down, what it reports, and the run's slice.

use super::*;
use crate::common::interrupt::{RefusedStop, scope_reads};
use crate::common::{FIXED_QUEUE, assert_json_exit, code, conforms, stderr, stdout};
use fastgate_base::RunId;
use fastgate_base::test_wait::{once, until};
use fastgate_fake_systemd::{Answer, FakeSystemd, Gate, Rule, Value as Property};
use fastgate_workspace::config::test_project::write as write_config;
use serde_json::Value;
use std::time::Duration;

fn read_log(doc: &Value, output: &Value) -> String {
    let path = output
        .as_str()
        .unwrap_or_else(|| panic!("missing log path\n{doc}"));
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read the log ({e})\n{doc}"))
}

/// Runs `command` through `queue exec` with a share of `memory`, which must end with `exit`. Its
/// document and the text of its log.
#[track_caller]
fn exec(s: &Sample, memory: &str, command: &[&str], exit: i32) -> (Value, String) {
    let flags = [
        "queue", "exec", "--json", "--edit", "--memory", memory, "--",
    ];
    let doc = assert_json_exit(&s.run(&[&flags, command].concat()), exit);
    let log = read_log(&doc, &doc["exec"]["output"]);
    (doc, log)
}

#[test]
fn an_interrupt_during_owned_setup_never_spawns_the_payload() {
    use crate::common::interrupt::interrupt_at_barrier;
    use fastgate_queue::{Store, TreeState};

    if crate::common::guard_off() {
        return;
    }
    let s = sample();
    let root = s.dir.path();
    // The manager carries out the create, and its reply waits for the test.
    let (created, release) = (root.join("created"), Gate::new());
    let held = release.clone();
    let bus = FakeSystemd::start_in(
        &s.runtime(),
        vec![Rule::on("StartTransientUnit").after(move |_| {
            std::fs::write(&created, "").expect("mark the create");
            held.wait_for(Duration::from_secs(6));
        })],
    )
    .expect("fake systemd bus");
    let out = interrupt_at_barrier(
        bus.point(s.command().args([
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
        ])),
        &root.join("created"),
        || release.open(),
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

/// A manager that answers reads of the launcher's scope with `answer`, and without an invocation
/// ID when it answers at all.
fn pending_scope(answer: Answer) -> RefusedStop {
    let sample = sample();
    let probed = sample.dir.path().join("scope-probed");
    let probes = scope_reads()
        .before(move |_| std::fs::write(&probed, "").expect("mark the probe"))
        .answer(answer)
        .edit(|_, scope| scope.set("InvocationID", &Property::Invocation(String::new())));
    RefusedStop::with_rules(sample, Answer::Drop, vec![probes])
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

/// A start whose launcher asks for its scope, with the first opening that this machine needs for
/// that. An opening that is too short for a busy machine ends before the launcher asks.
fn opening_scope(answered: bool) -> (RefusedStop, Bg) {
    let asked = ["3", "12", "48", "180"].into_iter().find_map(|seconds| {
        let fx = pending_scope(if answered {
            Answer::Forward
        } else {
            Answer::Hang
        });
        let opening = [("FG_TEST_OPENING_SECONDS", seconds)];
        let mut starter = start_pending_scope(&fx, &["--no-wait"], &opening);
        let probed = fx.sample.dir.path().join("scope-probed");
        until("the launcher asks for its scope or ends", || {
            probed.exists() || starter.wait_for_exit(Duration::ZERO).is_some()
        });
        probed.exists().then_some((fx, starter))
    });
    asked.expect("the launcher asks for its scope")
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
    once(|| {
        let text = std::fs::read_to_string(&ack).expect("read acknowledgement");
        let last = |line: &&str| *line == "cancelled" || line.starts_with("failed ");
        let found = text.lines().find(last).map(str::to_owned);
        found.ok_or_else(|| format!("the end of the scope's polling: {text}"))
    })
}

fn assert_scope_probe_retired(fx: &RefusedStop, run: &RunId) {
    use fastgate_queue::TreeState;

    let store = fx.store();
    assert!(!fx.sample.dir.path().join("scope-payload-ran").exists());
    assert!(
        fx.assert_retirement_pending(run) > 0,
        "an unproved slice stays charged"
    );

    until("the cleaner retires the owned slice", || {
        store.cleanup();
        store.tree(run).expect("tree") == TreeState::Exited
    });
}

#[test]
fn the_opening_watchdog_stops_missing_scope_invocation_probes() {
    if crate::common::guard_off() {
        return;
    }
    // A probe that is never answered ends with the opening, so it had no longer limit of its own.
    for answered in [true, false] {
        let (fx, mut starter) = opening_scope(answered);
        assert_eq!(starter.ends(), Some(3));
        let run = RunId::new(PENDING_SCOPE_RUN).expect("run ID");
        let terminal = scope_probe_ack(&fx, &run);
        assert!(
            terminal == "cancelled" || terminal.contains("start deadline expired"),
            "{terminal}"
        );
        assert_scope_probe_retired(&fx, &run);
    }
}

#[test]
fn a_cancel_mark_stops_missing_scope_invocation_probes() {
    if crate::common::guard_off() {
        return;
    }
    let fx = pending_scope(Answer::Forward);
    let mut starter = start_pending_scope(&fx, &[], &[]);
    let ready = fx.sample.dir.path().join("scope-probed");
    crate::common::busy::until_beside(&mut starter.child, "the scope request", || ready.exists());
    let cancel = fx.sample.run(&["queue", "cancel", PENDING_SCOPE_RUN]);
    assert_eq!(code(&cancel), 0, "{}", stderr(&cancel));
    assert_eq!(starter.ends(), Some(3));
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
    let fx = pending_scope(Answer::Forward);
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
            "echo before-interrupt; touch ready; exec sleep 600",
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
                "echo before-refusal; touch ready; exec sleep 600",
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
        "touch nested-ready; exec sleep 600",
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
    assert!(stdout(&out).contains("run shared ran"), "{}", stdout(&out));
}

#[test]
fn explicit_exec_cutoff_child() {
    if std::env::var_os("FG_TEST_EXPLICIT_EXEC_CUTOFF").is_none() {
        return;
    }
    use fastgate_queue::launch::StartWait;
    use fastgate_queue::{Queue, Store};
    use fastgate_schedule::{Ask, Class, Limits, Request, Wait};

    let home = fastgate_store::Home::open(&fastgate_store::locate().unwrap()).unwrap();
    let store = Store::open(&home).unwrap();
    let mut queue = Queue::new(store.clone(), Limits::test_defaults());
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
        ask: Ask {
            threads_min: 1,
            threads_max: 1,
            memory: 32 << 20,
            slots: Default::default(),
            shared_memory: Default::default(),
            services: Default::default(),
            service_bytes: 0,
            alone: false,
            grow: None,
            no_loan: false,
        },
        cap: parent.record().ticket.cap,
        expected_ms: None,
        pace: None,
        builds: None,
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
fn exec_shows_what_its_run_measured() {
    let s = sample();
    // Long enough to be sampled: a run that ends before its first sample is not measured.
    let out = s.run(&[
        "queue", "exec", "--json", "--edit", "--target", "m", "--", "sleep", "0.3",
    ]);
    let doc = assert_json_exit(&out, 0);
    assert_eq!(doc["exec"]["memory"], 1u64 << 30, "a GiB per thread");
    assert!(
        doc["exec"]["measured"]["peak"].is_u64(),
        "the run was measured"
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
    // A run inside it takes no second share: it has the outer run's ID and lease, whatever ID it
    // asks for, and writes its own document to the outer run's log.
    let nested = s.run(
        &[
            &args[..],
            &[
                bin, "queue", "exec", "--json", "--run", "inner", "--memory", memory, "--", "true",
            ],
        ]
        .concat(),
    );
    assert_eq!(code(&nested), 0, "{}{}", stderr(&nested), stdout(&nested));
    let outer_log = std::fs::read_to_string(log(&nested)).expect("the outer log");
    let inner: Value = serde_json::from_str(&outer_log).expect("the inner run's document");
    assert_eq!(inner["exec"]["run"], "again");
    assert!(inner["exec"]["measured"].is_null(), "{inner}");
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
fn a_killed_runs_slice_is_stopped_when_its_lease_is_reclaimed() {
    let s = sample();
    let mut full = fill(&s);
    // Crash a supervised run with an owned slice. Pending creation has its own recovery tests.
    launched(&s, "full", &mut full);
    let record = s.runtime().join("fastgate/queue/v5/leases/full.run");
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
    once(|| {
        let missing = format!("the end of the slice {}: {doc}", slice.display());
        (!slice.exists()).then_some(()).ok_or(missing)
    });
    settles(&s, 0, 0, &mut []);
}

#[test]
fn a_repository_with_no_config_is_a_project_too() {
    let s = sample();
    std::fs::remove_dir_all(s.dir.path().join(".fastgate")).expect("remove the config");
    let (doc, _) = exec(&s, EXEC_FIXTURE_MEMORY, &["true"], 0);
    assert!(
        !doc["exec"]["project"]
            .as_str()
            .unwrap_or_default()
            .is_empty(),
        "{doc}"
    );
}

/// fastgate names the manager's own runtime folder to systemd's clients. The payload of `queue exec`
/// and a run's target must still see exactly what the caller had, a missing variable included.
#[test]
fn a_payload_gets_the_callers_runtime_folder_and_bus_unchanged() {
    if crate::common::guard_off() {
        return;
    }
    const SHOW: &str = r#"printf '%s|%s|%s' "${XDG_RUNTIME_DIR-unset}" "${DBUS_SESSION_BUS_ADDRESS-unset}" "${FASTGATE_GUARD_RUNTIME-gone}""#;
    let s = sample();
    let shown = s.home.path().join("shown");
    s.write("show.sh", &format!("{SHOW} > '{}'\n", shown.display()));
    let app = "paths: ['**']\ncustom: { unit: { type: test, run: [sh, show.sh], reads: [] } }\n";
    s.config(&[("boundaries/app.yaml", app)]);
    let bus = "unix:path=/payload/bus";
    for (own, address) in [
        (None, Some(bus)),
        (Some(""), None),
        (Some("/payload/runtime"), Some(bus)),
    ] {
        let runtime = own.unwrap_or("unset");
        let run = |args: &[&str]| {
            let mut cmd = s.command();
            cmd.args(args);
            for (name, value) in [
                ("XDG_RUNTIME_DIR", own),
                ("DBUS_SESSION_BUS_ADDRESS", address),
            ] {
                match value {
                    Some(value) => cmd.env(name, value),
                    None => cmd.env_remove(name),
                };
            }
            assert_json_exit(&cmd.output().expect("fastgate runs"), 0)
        };
        let doc = run(&[
            "queue", "exec", "--json", "--edit", "--memory", "64MiB", "--", "sh", "-c", SHOW,
        ]);
        let want = format!("{runtime}|{}|gone", address.unwrap_or("unset"));
        assert_eq!(read_log(&doc, &doc["exec"]["output"]).trim(), want, "exec");
        let doc = run(&["run", "--only", "tests", "--json", "--no-cache"]);
        let seen = std::fs::read_to_string(&shown).unwrap_or_else(|e| panic!("{e}\n{doc}"));
        // A run keeps the login session's variables, such as its bus, from every target.
        assert_eq!(seen, format!("{runtime}|unset|gone"), "a target");
    }
}

#[cfg(target_os = "linux")]
#[test]
fn a_run_on_one_cpu_keeps_the_affinity_limit_in_its_report() {
    let of = fastgate_queue::machine::cpu_ticks().unwrap().cpus;
    if of <= 1 {
        return;
    }
    let s = sample();
    let app = "paths: ['**']\ncustom: { unit: { type: test, run: ['true'], reads: [] } }\n";
    s.config(&[("boundaries/app.yaml", app)]);
    let out = s
        .command_of(std::path::Path::new("taskset"))
        .env(fastgate_queue::TEST_HOST_LIMITS_ENV, "1")
        .args([
            "-c",
            "0",
            env!("CARGO_BIN_EXE_fastgate"),
            "run",
            "app.unit",
            "--no-cache",
            "--json",
        ])
        .output()
        .expect("taskset runs");
    let doc = assert_json_exit(&out, 0);
    let path = doc["log"]["report"].as_str().expect("report path");
    let saved: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved["cores"]["by"], "affinity", "{saved}");
    assert_eq!(saved["cores"]["threads"], 1);
    assert_eq!(saved["cores"]["of"], of);
}

#[cfg(target_os = "linux")]
fn taskset_zero(s: &Sample, args: &[&str]) -> std::process::Command {
    let mut cmd = s.command_of(std::path::Path::new("taskset"));
    cmd.args(["-c", "0", env!("CARGO_BIN_EXE_fastgate")])
        .args(args);
    cmd
}

#[cfg(target_os = "linux")]
#[test]
fn a_played_machine_never_reports_host_affinity_limits_in_queue_or_run() {
    if fastgate_queue::machine::cpu_ticks().unwrap().cpus <= 1 {
        return;
    }
    let s = sample();
    let app = "paths: ['**']\ncustom: { unit: { type: test, run: ['true'], reads: [] } }\n";
    s.config(&[("boundaries/app.yaml", app)]);
    let out = taskset_zero(&s, &["run", "app.unit", "--no-cache", "--json"])
        .output()
        .expect("taskset runs");
    let doc = assert_json_exit(&out, 0);
    assert!(doc.get("cores").is_none(), "{doc}");
    let saved: Value =
        serde_json::from_slice(&std::fs::read(doc["log"]["report"].as_str().unwrap()).unwrap())
            .unwrap();
    assert!(saved.get("cores").is_none(), "{saved}");

    let exec_args = [
        "queue",
        "exec",
        "--edit",
        "--run",
        "pinned",
        "--memory",
        EXEC_FIXTURE_MEMORY,
        "--",
        "sh",
        "-c",
        "touch pinned-ready; exec sleep 60",
    ];
    let mut held = taskset_zero(&s, &exec_args)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .expect("taskset exec spawns");
    let ready = s.dir.path().join("pinned-ready");
    crate::common::busy::until_beside(&mut held, "pinned exec ready", || ready.exists());
    let listed = s.run(&["queue"]);
    let _ = s.run(&["queue", "cancel", "pinned"]);
    let _ = held.wait();
    assert_eq!(code(&listed), 0, "{}", stderr(&listed));
    let shown = stdout(&listed);
    assert!(
        shown.contains("pinned") && !shown.contains("may use "),
        "{shown}"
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
    let command = [
        "sh",
        "-c",
        "printf 'received: %s\\n' \"$2\"",
        "label",
        "--token",
        secret,
    ];
    let (_, text) = exec(&s, "64MiB", &command, 0);
    assert_eq!(text, "received: [redacted]\n");

    let bin = env!("CARGO_BIN_EXE_fastgate");
    let command = [
        bin, "queue", "exec", "--edit", "--memory", "64MiB", "--", "sh", "-c", "exit 4", "label",
        secret,
    ];
    let (_, text) = exec(&s, "64MiB", &command, 1);
    assert!(
        !text.contains(secret),
        "argument unexpectedly appeared in nested output"
    );
    assert!(text.contains("sh"), "the nested command must run: {text:?}");
}

#[test]
fn passwords_shaped_like_credential_headers_are_masked_in_the_retained_log() {
    let s = sample();
    let command = [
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
    ];
    let (_, text) = exec(&s, "64MiB", &command, 0);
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
    let command = ["sh", "-c", script, "nested", bin];
    let (_, text) = exec(&s, "64MiB", &command, 0);
    assert!(text.contains("inner: [redacted]"), "{text:?}");
    assert!(!text.contains("fixture-nested-only"));
}

#[test]
fn a_labelled_authorization_argument_is_redacted_before_retention() {
    let s = sample();
    let command = [
        "sh",
        "-c",
        r#"printf '%s\n' "$1"; printf '%s\n' "${1##* }""#,
        "echo-header",
        "Authorization: Bearer synthetic-bearer==",
    ];
    let (_, text) = exec(&s, "64MiB", &command, 0);
    assert_eq!(text, "Authorization: Bearer [redacted]\n[redacted]\n");
}

#[test]
fn a_nested_secret_stays_redacted_across_stdout_and_stderr() {
    let s = sample();
    let bin = env!("CARGO_BIN_EXE_fastgate");
    let script = r#"AUTH_TOKEN=fixture-nested-only exec "$1" queue exec --edit --memory 64MiB -- sh -c 'printf "inner: fixture-nested-"; printf "only\n" >&2'"#;
    let command = ["sh", "-c", script, "nested", bin];
    let (_, text) = exec(&s, "64MiB", &command, 0);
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
    let command = ["sh", "-c", script, "echo-token", &token, &padded];
    let (_, text) = exec(&s, "64MiB", &command, 0);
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
    let command = ["sh", "-c", script, "nested", bin];
    let (_, text) = exec(&s, "64MiB", &command, 0);
    assert!(text.contains("piped: [redacted]"), "{text:?}");
    assert!(!text.contains("synthetic-pipe-"), "{text:?}");
}

#[test]
fn queue_exec_uses_an_explicit_projects_identity() {
    let s = sample();
    named(&s, "alt", "explicit-test");
    let output = s
        .command()
        .env(FIXED_QUEUE.0, FIXED_QUEUE.1)
        .args([
            "queue",
            "exec",
            "--json",
            "--config",
            "alt/.fastgate/fastgate.yaml",
        ])
        .args(["--edit", "--threads", "3", "--memory", "64MiB"])
        .args(["--", "sh", "-c", "echo width=$FASTGATE_LEASE_THREADS"])
        .output()
        .expect("runs");
    let doc: Value = serde_json::from_slice(&output.stdout).expect("queue execution JSON");
    assert_eq!(code(&output), 0, "{doc:#}");
    assert_eq!(doc["exec"]["project"], "explicit-test");
    assert_eq!(doc["exec"]["threads"], 3, "{doc:#}");
}

/// Writes a project with this identity into the sample's folder `at`.
fn named(s: &Sample, at: &str, id: &str) {
    let settings = format!("id: {id}\n");
    let files = [
        ("fastgate.yaml", settings.as_str()),
        ("boundaries/all.yaml", "paths: ['**']\n"),
    ];
    write_config(&s.dir.path().join(at), &files);
}

#[test]
fn a_nested_run_names_the_project_mismatch_and_says_how_to_fix_it() {
    let s = sample();
    let root = s.dir.path();
    named(&s, ".", "outer-project");
    let app = "paths: ['**']\ncustom: { job: { type: test, run: [touch, ran], reads: [] } }\n";
    let inner = [
        ("fastgate.yaml", "id: inner-project\n"),
        ("boundaries/app.yaml", app),
    ];
    write_config(&root.join("inner"), &inner);
    let command = [
        env!("CARGO_BIN_EXE_fastgate"),
        "run",
        "--json",
        "--config",
        "inner/.fastgate/fastgate.yaml",
        "app.job",
    ];
    let (outer, log) = exec(&s, "64MiB", &command, 1);
    let inner: Value = serde_json::from_str(&log).expect("inner execution JSON");
    assert_eq!(outer["exec"]["exit_code"], 2, "{outer:#}");
    assert_eq!(inner["diagnostics"][0]["code"], "FG8029", "{inner:#}");
    let cause = inner["diagnostics"][0]["cause"].as_str().unwrap();
    assert!(cause.contains("nested project `inner-project`"), "{cause}");
    assert!(cause.contains("project `outer-project`"), "{cause}");
    assert!(cause.contains("use the same project config"), "{cause}");
    assert!(!root.join("inner/ran").exists());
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
    named(&s, ".", "shared-name");
    named(&s, "other", inner_project);
    let command = [
        env!("CARGO_BIN_EXE_fastgate"),
        "queue",
        "exec",
        "--json",
        "--edit",
        "--config",
        "other/.fastgate/fastgate.yaml",
        "--memory",
        "64MiB",
        "--",
        "touch",
        "ran",
    ];
    let (doc, log) = exec(&s, "64MiB", &command, 1);
    assert_eq!(doc["exec"]["exit_code"], 2, "{doc:#}\n{log}");
    let inner: Value = serde_json::from_str(&log).expect("inner execution JSON");
    assert_eq!(inner["diagnostics"][0]["code"], "FG8019", "{log}");
    assert!(log.contains("in another checkout"), "{log}");
    assert!(!root.join("ran").exists());
}

#[test]
fn an_opt_in_tmpfs_stages_logs_and_publishes_them_to_the_home() {
    let s = super::sample();
    let ram = s.runtime();
    let app = r#"paths: ['**']
custom:
  stage:
    type: test
    run: [sh, -ec, 'test -n "$(ls -A "$FG_TEMP_CONTROL/logs")"; echo "$TMPDIR" > temp-location; echo staged-log']
    reads: []
"#;
    s.config(&[("boundaries/app.yaml", app)]);
    let out = s
        .command()
        .env("FASTGATE_TMPFS_DIR", &ram)
        .args(["run", "--json", "app.stage"])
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
    let app = r#"paths: ['**']
custom:
  write:
    type: test
    run: [sh, -ec, "dd if=/dev/zero of=writes bs=1048576 count=16 conv=fsync status=none; sleep 10; touch natural-exit"]
    reads: []
"#;
    s.config(&[("boundaries/app.yaml", app)]);
    let out = s.run(&["run", "--json", "--write-cap", "8388608", "app.write"]);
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
    let script = r#"printf '%s\n' "$TMPDIR" > temp-location
           mkdir -m 000 "$TMPDIR/private""#;
    let (result, _) = exec(&s, "64MiB", &["sh", "-ec", script], 0);
    assert_eq!(result["exec"]["exit_code"], 0, "{result}");
    let path = std::fs::read_to_string(s.dir.path().join("temp-location")).expect("directory used");
    let root = path.trim();
    assert!(result["exec"].get("tmpfs").is_none(), "{result}");
    // A private queue in RAM keeps its runs' folders beside itself.
    assert!(
        std::path::Path::new(root).starts_with(s.runtime()),
        "{root}"
    );
    // Another run may take the folder's name at once, so only this run's own folder tells.
    assert!(
        !std::path::Path::new(root).join("private").exists(),
        "{root} survived retirement"
    );
}

#[test]
fn a_tmpdir_that_cannot_be_cleaned_preserves_the_command_verdict() {
    let s = super::sample();
    // Another folder in the place of the claimed one is not this run's to remove.
    let replace = r#"run=${TMPDIR%/data}; mv "$run" "$run.moved"; mkdir -m 700 "$run""#;
    for exit in [0, 1] {
        let script = format!("{replace}; exit {exit}");
        let (doc, log) = exec(&s, "64MiB", &["sh", "-ec", &script], exit);
        assert_eq!(doc["exec"]["exit_code"], exit, "{doc:#}\n{log}");
        assert!(doc["exec"].get("tmpfs").is_none(), "{doc:#}");
        assert!(
            log.contains("fastgate: private RAM temporary space could not be cleaned"),
            "{log}"
        );
    }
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
    assert!(result["exec"].get("tmpfs").is_none(), "{result}");
}

#[test]
fn inherited_exec_does_not_require_the_reserve_twice() {
    inherited_start("memory", false);
}

#[test]
fn inherited_exec_still_refuses_a_start_below_the_memory_floor() {
    inherited_start("floor", true);
}

fn inherited_start(limit: &str, blocked: bool) {
    use crate::common::busy::{piped, until_output};
    use std::io::Write;

    let s = sample();
    let mut outer = piped(s.command()
        .args(["queue", "exec", "--edit", "--run", "parent-reserve", "--memory", "64MiB", "--",
            "sh", "-c", r#"echo ready; read go || exit 4; exec "$1" queue exec --no-wait --memory 64MiB -- touch nested-started"#,
            "fixture", env!("CARGO_BIN_EXE_fastgate")])
        .stdin(Stdio::piped()));
    let mut pipe = outer.stdout.take().expect("stdout");
    let ready = until_output(&mut outer, &mut pipe, "the parent is ready", |bytes| {
        bytes.contains(&b'\n')
    });
    assert_eq!(ready, b"ready\n");
    outer.stdout = Some(pipe);

    // The reserve limits new leases. The live floor also gates producers
    // that already own a share. Change only this private fixture's record.
    s.keep_free("parent-reserve", limit, u64::MAX);
    let (why, out) = s.json(&["queue", "why", "parent-reserve"]);
    assert_eq!(code(&out), 0, "{why}");
    let reason = &why["why"][0]["memory_start_block"];
    let below = "below the memory floor";
    if blocked {
        assert!(reason.as_str().is_some_and(|r| r.contains(below)), "{why}");
    } else {
        assert!(reason.is_null(), "{why}");
    }
    writeln!(outer.stdin.take().expect("stdin"), "go").expect("release the nested command");
    let out = outer.wait_with_output().expect("wait");
    assert_eq!(code(&out), if blocked { 3 } else { 0 }, "{}", stderr(&out));
    if blocked {
        assert!(stderr(&out).contains(below), "{}", stderr(&out));
    }
    assert_eq!(s.dir.path().join("nested-started").exists(), !blocked);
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

#[test]
fn queue_exec_and_queue_commands_go_on_past_a_faulty_boundary_with_a_warning() {
    let s = sample();
    let root = s.dir.path();
    let broken = "paths: ['**']\nreuse: never\n";
    write_config(
        root,
        &[
            ("fastgate.yaml", "id: broken-boundary-app\n"),
            ("boundaries/bad.yaml", broken),
        ],
    );

    // `queue exec` goes on with the project's identity and a warning.
    let (doc, log) = exec(&s, "64MiB", &["sh", "-c", "echo ran"], 0);
    assert_eq!(doc["exec"]["project"], "broken-boundary-app", "{doc:#}");
    assert!(log.contains("ran"), "{log}");
    assert!(
        doc["diagnostics"].as_array().is_some_and(|diags| diags
            .iter()
            .any(|d| d["code"] == "FG2013" && d["severity"] == "warning")),
        "expected FG2013 warning in queue exec JSON:\n{doc:#}"
    );

    let text_out = s.run(&["queue", "exec", "--edit", "--memory", "64MiB", "--", "true"]);
    assert_eq!(code(&text_out), 0, "{}", stderr(&text_out));
    assert!(
        stderr(&text_out).contains("warning[FG2013]"),
        "expected FG2013 warning on stderr:\n{}",
        stderr(&text_out)
    );

    // Other queue commands also work inside the project.
    for args in [
        &["queue", "--json"][..],
        &["queue", "why", "--json"][..],
        &[
            "queue",
            "cancel",
            "--project",
            "broken-boundary-app",
            "--json",
        ][..],
    ] {
        let out = s.run(args);
        assert_json_exit(&out, 0);
    }

    // `run` and `gate` still stop with FG2013.
    for args in [
        &["run", "--only", "tests", "--json"][..],
        &["run", "--delta", "HEAD", "--json"][..],
    ] {
        let out = s.run(args);
        let err = assert_json_exit(&out, 2);
        assert!(
            err["diagnostics"].as_array().is_some_and(|diags| diags
                .iter()
                .any(|d| d["code"] == "FG2013" && d["severity"] == "error")),
            "expected FG2013 error for {args:?}:\n{err:#}"
        );
    }

    // Without an explicit `id`, `queue exec` still falls back to the repository identity.
    write_config(
        root,
        &[("fastgate.yaml", "{}\n"), ("boundaries/bad.yaml", broken)],
    );
    let (doc, _) = exec(&s, "64MiB", &["true"], 0);
    assert!(
        doc["diagnostics"].as_array().is_some_and(|diags| diags
            .iter()
            .any(|d| d["code"] == "FG2013" && d["severity"] == "warning")),
        "expected FG2013 warning without explicit id:\n{doc:#}"
    );
}

#[test]
fn a_queue_exec_memory_stop_names_its_own_limit_flag() {
    if crate::common::guard_off() || fastgate_exec::outside::reran() {
        return;
    }
    let sample = sample();
    let out = sample.run(&[
        "queue",
        "exec",
        "--json",
        "--edit",
        "--memory",
        "64MiB",
        "--",
        "python3",
        "-c",
        "data=bytearray(96 << 20)",
    ]);
    let doc = assert_json_exit(&out, 3);
    let stop = doc["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "FG8024")
        .unwrap_or_else(|| panic!("{doc}"));
    let cause = stop["cause"].as_str().unwrap();
    assert!(
        cause.contains("Run limit 64.0 MiB, grant 64.0 MiB"),
        "{cause}"
    );
    assert!(cause.contains("fastgate queue exec --memory"), "{cause}");
}
