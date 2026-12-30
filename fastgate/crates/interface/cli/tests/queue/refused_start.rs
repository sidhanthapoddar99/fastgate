//! A refused or lost systemd slice launch must not hold the machine's threads.

use super::*;
use crate::common::busy::{Running, piped, until_beside};
use crate::common::{assert_json_exit, code, conforms, guard_off, stderr, stdout};
use fastgate_base::test_wait::once;
use fastgate_fake_systemd::{Answer, Call, FakeSystemd, Gate, Rule};

/// `fastgate queue exec` of `run` on every thread the machine has.
fn exec(s: &Sample, run: &str) -> Command {
    let threads = fastgate_queue::machine::own_threads().expect("fixture threads");
    let mut cmd = s.command();
    cmd.args(["queue", "exec", "--json", "--edit", "--run", run])
        .args(["--threads", &threads.to_string()])
        .args(["--memory", EXEC_FIXTURE_MEMORY]);
    cmd
}

/// The answer the bus gives when the manager's never came: the manager may have carried the call
/// out all the same.
fn lost_answer() -> Answer {
    Answer::error("org.freedesktop.DBus.Error.NoReply", "Connection timed out")
}

/// Every call but a read of a unit's properties, which the real manager answers.
fn requests() -> Rule {
    Rule::when(|call| !call.reads())
}

/// A bus in the sample's runtime folder on which every request gets `answer`.
fn every_request(s: &Sample, answer: Answer) -> FakeSystemd {
    bus(s, vec![requests().answer(answer)])
}

fn bus(s: &Sample, rules: Vec<Rule>) -> FakeSystemd {
    FakeSystemd::start_in(&s.runtime(), rules).expect("fake systemd bus")
}

/// Any request the fixture does not expect fails as no manager would refuse it.
fn unexpected() -> Rule {
    requests().answer(Answer::error(
        "org.freedesktop.DBus.Error.AccessDenied",
        "the fixture does not expect this call",
    ))
}

fn exec_on(s: &Sample, run: &str, bus: &FakeSystemd) -> Command {
    let mut cmd = exec(s, run);
    bus.point(&mut cmd).args(["--", "true"]);
    cmd
}

/// The first call of `member` the bus saw.
fn first_call(bus: &FakeSystemd, member: &str) -> Option<Call> {
    bus.calls_to(member).into_iter().next()
}

/// Starts `cmd` with no streams of the test's own, so nothing it leaves behind holds them.
fn start(cmd: &mut Command) -> Running {
    piped(cmd.stdin(Stdio::null()))
}

/// What `read` gives once it gives anything.
#[track_caller]
fn eventually<T>(what: &str, mut read: impl FnMut() -> Option<T>) -> T {
    once(|| read().ok_or(what))
}

fn written(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.ends_with('\n').then(|| text.trim().to_owned())
}

/// The state the user manager gives `unit`. No answer is a failure, never a state.
#[track_caller]
fn state(unit: &str) -> String {
    let shown = Command::new("systemctl")
        .args([
            "--user",
            "show",
            "--property=ActiveState",
            "--value",
            "--",
            unit,
        ])
        .output()
        .expect("ask systemd");
    assert!(shown.status.success(), "{unit}: {}", stderr(&shown));
    stdout(&shown).trim().to_owned()
}

fn active(unit: &str) -> bool {
    state(unit) == "active"
}

/// The cgroup of the slice `unit`, which nests in one folder for each prefix of its name.
fn cgroup(unit: &str) -> std::path::PathBuf {
    let mut dir = std::path::PathBuf::from(format!(
        "/sys/fs/cgroup{}",
        fastgate_exec::isolation::systemd::cgroup::manager::manager_cgroup_path()
    ));
    let name = unit.strip_suffix(".slice").expect("a slice");
    for (end, _) in name.match_indices('-') {
        dir.push(format!("{}.slice", &name[..end]));
    }
    dir.join(unit)
}

/// The slice `unit` has no cgroup left, and the manager says that it ended.
#[track_caller]
fn assert_retired(unit: &str) {
    let dir = cgroup(unit);
    assert!(!dir.exists(), "{} was left behind", dir.display());
    eventually("the slice never became inactive", || {
        (state(unit) == "inactive").then_some(())
    });
}

/// Runs `next` on every thread. It either may not wait, or would wait until its admission ends.
#[track_caller]
fn threads_are_free(next: &mut Command) {
    assert_json_exit(&next.output().expect("next run"), 0);
}

fn is_scope(call: &Call) -> bool {
    call.member == "StartTransientUnit"
        && call
            .first
            .as_deref()
            .is_some_and(|name| name.ends_with(".scope"))
}

/// The launcher is in its scope, with every limit, by one call, and a scope that was not made is
/// an error: nothing ever runs without the run's limits.
#[test]
fn a_launcher_starts_its_command_only_in_a_scope_one_call_made() {
    if guard_off() {
        return;
    }
    let s = sample();
    let seen = bus(&s, vec![]);
    let doc = assert_json_exit(&exec_on(&s, "placed", &seen).output().expect("runs"), 0);
    let calls: Vec<_> = seen.calls().into_iter().filter(is_scope).collect();
    assert_eq!(calls.len(), 1, "one call makes the scope: {calls:?} {doc}");
    for part in [
        "\"PIDs\"",
        "\"MemoryMax\"",
        "(\"MemorySwapMax\", <uint64 0>)",
    ] {
        assert!(calls[0].args.contains(part), "{part}: {}", calls[0].args);
    }
    // Without a write cap too, so the run's slice hands `io` down for as long as it lives.
    assert_eq!(
        calls[0].args.contains("(\"IOAccounting\", <true>)"),
        fastgate_exec::isolation::systemd::scope::io_available(),
        "{}",
        calls[0].args
    );
    drop(seen);

    let ran = s.home.path().join("ran");
    let refused = Answer::error("org.freedesktop.DBus.Error.Failed", "fixture refusal");
    let refusing = bus(&s, vec![Rule::when(is_scope).answer(refused)]);
    let mut cmd = exec(&s, "refused-scope");
    refusing.point(&mut cmd).arg("--").arg("touch").arg(&ran);
    let out = cmd.output().expect("runs");
    assert_eq!(code(&out), 3, "{}", stdout(&out));
    assert!(stdout(&out).contains("fixture refusal"), "{}", stdout(&out));
    assert!(!ran.exists(), "the command ran without its scope");
    drop(refusing);
    threads_are_free(exec(&s, "after").args(["--", "true"]));
}

/// systemd reports a start job that fails after it took the call to nobody, so only the launcher
/// can say why its run never started, and it has to before its opening time is over.
#[test]
fn a_launcher_whose_scope_never_comes_says_so() {
    if guard_off() {
        return;
    }
    let s = sample();
    let ran = s.home.path().join("ran");
    let taken = bus(
        &s,
        vec![Rule::when(is_scope).answer(Answer::Path("/job/1".into()))],
    );
    let mut cmd = exec(&s, "never-placed");
    taken.point(&mut cmd).env("FG_TEST_OPENING_SECONDS", "20");
    let out = cmd.arg("--").arg("touch").arg(&ran).output().expect("runs");
    assert_eq!(code(&out), 3, "{}", stdout(&out));
    assert!(
        stdout(&out).contains("did not enter the run's scope"),
        "{}",
        stdout(&out)
    );
    assert!(!ran.exists(), "the command ran without its scope");
}

#[test]
fn a_refused_slice_launch_frees_threads_and_reports_systemds_reason() {
    if guard_off() {
        return;
    }
    let s = sample();
    let reason = "Value specified in CPUWeight is out of range";
    let bus = every_request(
        &s,
        Answer::error("org.freedesktop.DBus.Error.InvalidArgs", reason),
    );
    let refused = exec_on(&s, "refused", &bus).output();
    let doc = assert_json_exit(&refused.expect("refused run"), 3).to_string();
    assert!(doc.contains("FG8011") && doc.contains(reason), "{doc}");

    let mut next = exec(&s, "after-refused");
    next.args(["--no-wait", "--", "true"]);
    threads_are_free(&mut next);
}

#[test]
fn a_lost_answer_is_explained_in_queue_status_and_settled_by_cancel() {
    if guard_off() {
        return;
    }
    let s = sample();
    let bus = every_request(&s, lost_answer());
    let lost = exec_on(&s, "lost-answer", &bus).output();
    assert_json_exit(&lost.expect("lost-answer run"), 3);

    let repair = "fastgate queue cancel lost-answer";
    let status = stdout(&s.run(&["queue"]));
    assert!(status.contains(repair), "{status}");
    let (doc, out) = s.json(&["queue"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    conforms(&s, &["queue"], &doc);
    let why = &doc["queue"]["running"][0]["launch_uncertainty"];
    assert!(
        why.as_str().is_some_and(|why| why.contains(repair)),
        "{doc:#}"
    );
    let (doc, out) = s.json(&["queue", "why", "lost-answer"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    conforms(&s, &["queue", "why"], &doc);

    let (doc, out) = s.json(&["queue", "cancel", "lost-answer"]);
    assert_eq!(code(&out), 0, "{doc:#}\n{}", stderr(&out));
    conforms(&s, &["queue", "cancel"], &doc);

    let mut next = exec(&s, "after-cancel");
    next.args(["--no-wait", "--", "true"]);
    threads_are_free(&mut next);
}

#[test]
fn a_starter_killed_between_claim_and_request_frees_threads() {
    if guard_off() {
        return;
    }
    let s = sample();
    let bus = every_request(&s, Answer::Hang);
    let mut starter = start(&mut exec_on(&s, "killed-mid-submit", &bus));
    until_beside(&mut starter, "the start request", || {
        first_call(&bus, "StartTransientUnit").is_some()
    });

    // The bus keeps the request, so it never reaches systemd.
    let _ = starter.kill();
    let _ = starter.wait();

    eventually("the lost launch is never named", || {
        stdout(&s.run(&["queue"]))
            .contains("fastgate queue cancel killed-mid-submit")
            .then_some(())
    });
    // The waiting run settles the lost launch by itself.
    let mut next = exec(&s, "after-killed");
    next.args(["--", "true"]);
    threads_are_free(&mut next);
}

/// The manager is busy: it reads the start of a run that is dead by now, and only then the question
/// whether it holds that run's slice. So the threads stay held until the slice is stopped.
#[test]
fn a_starter_killed_between_its_request_and_the_answer_leaves_no_slice() {
    if guard_off() {
        return;
    }
    let s = sample();
    let (busy, started) = (Gate::new(), Gate::new());
    let (held, done, before) = (busy.clone(), started.clone(), started);
    let start_rule = Rule::on("StartTransientUnit")
        .before(move |_| held.wait())
        .after(move |_| done.open());
    let question = Rule::on("GetUnit").before(move |_| before.wait());
    let bus = bus(&s, vec![start_rule, question]);
    let mut starter = start(&mut exec_on(&s, "late", &bus));
    let mut unit = None;
    until_beside(&mut starter, "the start request", || {
        unit = first_call(&bus, "StartTransientUnit").and_then(|call| call.first);
        unit.is_some()
    });
    let unit = unit.expect("the requested unit");
    let _ = starter.kill();
    let _ = starter.wait();
    eventually("the lost launch is never named", || {
        stdout(&s.run(&["queue"]))
            .contains("fastgate queue cancel late")
            .then_some(())
    });
    nothing_settles_while_the_lease_is_locked(&s, "late");

    let mut next = start(&mut exec_on(&s, "after-late", &bus));
    until_beside(&mut next, "the query about the start", || {
        first_call(&bus, "GetUnit").is_some()
    });
    let early = next.try_wait().expect("next run");
    busy.open();
    assert_eq!(early, None, "the start could still make a slice");
    let ended = eventually("the next run never started", || {
        next.try_wait().expect("next run")
    });
    assert!(ended.success(), "{ended}");
    assert_retired(&unit);
}

/// Whoever holds the lock of a dead run's lease may still send its request.
#[track_caller]
fn nothing_settles_while_the_lease_is_locked(s: &Sample, run: &str) {
    let store = crate::common::interrupt::active_store(&s.runtime().join("fastgate/queue"));
    let run_id = fastgate_base::RunId::new(run).expect("run ID");
    let lease = std::fs::File::open(store.lease_path(&run_id)).expect("the run's lease");
    lease.lock().expect("hold the lease");
    let status = stdout(&s.run(&["queue"]));
    assert!(
        status.contains("its request to systemd has not ended"),
        "{status}"
    );
    assert!(!status.contains(&format!("queue cancel {run}")), "{status}");
    let cancel = s.run(&["queue", "cancel", "--json", run]);
    let doc = assert_json_exit(&cancel, 3).to_string();
    assert!(
        doc.contains("FG8015") && doc.contains("request to systemd, has not ended"),
        "{doc}"
    );
}

#[test]
fn a_run_that_does_not_wait_settles_a_lost_answer_for_the_next_one() {
    if guard_off() {
        return;
    }
    let s = sample();
    let submit = bus(
        &s,
        vec![
            Rule::on("StartTransientUnit").answer(lost_answer()),
            unexpected(),
        ],
    );
    let lost = exec_on(&s, "lost-answer", &submit).output();
    assert_json_exit(&lost.expect("lost-answer run"), 3);
    let unit = first_call(&submit, "StartTransientUnit")
        .and_then(|call| call.first)
        .expect("the submitted unit");
    drop(submit);
    let no_wait = |run| {
        let mut cmd = exec(&s, run);
        cmd.args(["--no-wait", "--", "true"]);
        cmd
    };
    // A no-wait caller gives cleanup a bounded chance to ask the manager.
    // A lost reply keeps the charge. Only confirmed absence frees the next run.
    let absent = Answer::error(
        "org.freedesktop.systemd1.NoSuchUnit",
        format!("Unit {unit} not loaded."),
    );
    for (run, answer) in [("unconfirmed", lost_answer()), ("refused", absent)] {
        let asked = unit.clone();
        let query = bus(
            &s,
            vec![
                Rule::on("GetUnit")
                    .and(move |call| call.first.as_deref() == Some(asked.as_str()))
                    .answer(answer),
                unexpected(),
            ],
        );
        let refused = query
            .point(&mut no_wait(run))
            .output()
            .expect("refused run");
        let doc = assert_json_exit(&refused, 3).to_string();
        assert!(doc.contains("FG8004"), "{doc}");
        assert_eq!(query.calls_to("GetUnit").len(), 1, "one probe per refusal");
    }
    threads_are_free(&mut no_wait("next"));
}

#[test]
fn a_project_cancel_settles_its_lost_answers() {
    if guard_off() {
        return;
    }
    let s = sample();
    let bus = every_request(&s, lost_answer());
    let lost = exec_on(&s, "lost-answer", &bus).output();
    assert_json_exit(&lost.expect("lost-answer run"), 3);
    let (doc, _) = s.json(&["queue"]);
    let project = doc["queue"]["running"][0]["project"]
        .as_str()
        .expect("project");
    let (doc, out) = s.json(&["queue", "cancel", "--project", project]);
    assert_eq!(code(&out), 0, "{doc:#}\n{}", stderr(&out));

    let mut next = exec(&s, "after-cancel");
    next.args(["--no-wait", "--", "true"]);
    threads_are_free(&mut next);
}

/// Another manager truthfully says that it holds no such unit. The start that the account's own
/// manager accepted is live all the same, so a later login that names the other manager in its
/// environment must still find the unit and stop it before the threads are free.
#[test]
fn a_login_with_another_manager_settles_an_accepted_start_through_the_accounts_own() {
    if guard_off() {
        return;
    }
    let s = sample();
    // The manager carries the start out, and the starter dies before the reply reaches it.
    let (accepted, release) = (Gate::new(), Gate::new());
    let (done, held) = (accepted.clone(), release.clone());
    let own = FakeSystemd::start(vec![Rule::on("StartTransientUnit").after(move |_| {
        done.open();
        held.wait();
    })])
    .expect("the account's bus");
    let mut starter = start(&mut exec_on(&s, "accepted", &own));
    until_beside(&mut starter, "the start request", || {
        accepted.wait_for(Duration::ZERO)
    });
    let call = first_call(&own, "StartTransientUnit").expect("the start");
    let unit = call.first.expect("the unit's name");
    let _ = starter.kill();
    let _ = starter.wait();
    release.open();
    drop(own);
    eventually("the accepted unit never ran", || {
        active(&unit).then_some(())
    });
    assert!(cgroup(&unit).is_dir(), "{unit} has no cgroup to retire");

    let other = FakeSystemd::start(vec![Rule::any().answer(Answer::error(
        "org.freedesktop.systemd1.NoSuchUnit",
        format!("Unit {unit} not loaded."),
    ))])
    .expect("another manager's bus");
    let mut next = exec(&s, "after-accepted");
    next.args(["--", "true"])
        .envs(other.env())
        .env_remove(fastgate_fake_systemd::MANAGER_ENV);
    threads_are_free(&mut next);
    assert!(other.calls().is_empty(), "{:?}", other.calls());
    assert_retired(&unit);
}

/// A nested run's slice lies in its parent's, so nothing that settles the nested launch may start
/// the dead parent's slice again: its lease could then not be read, and no run would start.
#[test]
fn a_nested_lost_answer_never_brings_its_dead_parents_slice_back() {
    if guard_off() {
        return;
    }
    let s = sample();
    let (placed, nested) = (s.home.path().join("placed"), s.home.path().join("nested"));
    let script = r#"cat /proc/self/cgroup > "$FG_PLACED"
unset FASTGATE_LEASE
FG_TEST_MANAGER=$FG_BUS_RUNTIME "$FG_BIN" queue exec --run child --edit --threads 1 --memory 16MiB -- true
echo "$?" > "$FG_NESTED"
exec sleep 60"#;
    let lost = every_request(&s, lost_answer());
    let mut parent = exec(&s, "parent");
    parent
        .args(["--", "/bin/sh", "-c", script])
        .env("FG_PLACED", &placed)
        .env("FG_NESTED", &nested)
        .env("FG_BUS_RUNTIME", lost.runtime())
        .env("FG_BIN", s.command().get_program());
    let mut starter = start(&mut parent);
    let mut result = None;
    until_beside(&mut starter, "the nested run to finish", || {
        result = written(&nested);
        result.is_some()
    });
    assert_eq!(result.as_deref(), Some("3"));
    assert!(
        !lost.calls_to("StartTransientUnit").is_empty(),
        "the nested run's start got the lost answer"
    );
    let placed = written(&placed).expect("the parent's cgroup");
    // A run that starts these tests has a slice of its own above the parent's. The parent's slice
    // is the deepest one its shell sits in: its name nests in whatever slice holds the tests, or
    // stands alone at the user manager's top when the tests run outside it.
    let own = std::fs::read_to_string("/proc/self/cgroup").expect("the test's cgroup");
    let unit = placed
        .split('/')
        .filter(|part| !own.split('/').any(|above| above.trim_end() == *part))
        .rfind(|part| part.ends_with(".slice"))
        .expect("the parent's slice");
    assert!(active(unit), "{unit}");

    let _ = starter.kill();
    let _ = starter.wait();
    s.run(&["queue", "cancel", "parent"]);
    for run in ["after-1", "after-2"] {
        let mut next = exec(&s, run);
        next.args(["--", "true"]);
        threads_are_free(&mut next);
    }
    assert_retired(unit);
}
