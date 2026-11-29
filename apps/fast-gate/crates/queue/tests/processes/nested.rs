//! Admission from inside a run, including changes to its enclosing registration.
use super::{Mode, await_file, exit_status, helper, queue, request, serial};
use fast_gate_queue::{Class, Wait};

#[test]
fn nested_admissions_share_the_enclosing_runs_already_reserved_pool_even_when_alone() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let q = queue(root);
    let mut req = request("outer", "p", Class::Suite, 2);
    req.ask.alone = true;
    req.ask = req.ask.connections("pg", 1, 4).expect("part of the pool");
    let mut outer = q.admit(req, Wait::No, &mut |_| {}).expect("alone lease");
    let (argv, vars) = helper::helper_command(root, Mode::Claim, "nested", "p", Class::Suite, 1);
    let mut nested: Vec<std::ffi::OsString> = [
        "sh",
        "-c",
        r#""$@"; first=$?; "$@"; second=$?; [ "$first" = "11" ] && [ "$second" = "11" ]"#,
        "two-nested-admissions",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    nested.extend(argv);
    let fast_gate_queue::Launch::Started(started) = outer
        .launch(&nested, |cmd| {
            cmd.envs(vars);
        })
        .expect("launch")
    else {
        panic!("unexpected cancellation");
    };
    assert_eq!(
        started.wait().expect("ends").ended,
        fast_gate_queue::Ended::Exited(exit_status(0))
    );
}

/// The exit of a one-thread run started inside `outer`'s lease after `damage` rewrote that lease
/// in place: 11 when it took the lease as its own, 10 when it took a new one beside it, 3 when the
/// lease could not be trusted.
fn inside_a_damaged_lease(damage: impl FnOnce(&mut serde_json::Value)) -> i32 {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let q = queue(root);
    let mut outer = q
        .admit(
            request("outer", "p", Class::Suite, 6),
            Wait::No,
            &mut |_| {},
        )
        .expect("the outer run");
    let path = q.store.root().join("leases/outer.json");
    let intact = std::fs::read(&path).expect("read");
    let mut doc: serde_json::Value = serde_json::from_slice(&intact).expect("JSON");
    damage(&mut doc);
    let (argv, vars) = helper::helper_command(root, Mode::NoWait, "inner", "p", Class::Suite, 1);
    let mut paused: Vec<std::ffi::OsString> = [
        "sh", "-c",
        r#"echo ready > ready; while [ ! -f go ]; do sleep 0.01; done;
           "$@"; code=$?; echo $code > result; while [ ! -f restored ]; do sleep 0.01; done; exit $code"#,
        "paused-inner",
    ].into_iter().map(Into::into).collect();
    paused.extend(argv);
    let fast_gate_queue::Launch::Started(started) = outer
        .launch(&paused, |cmd| {
            cmd.envs(vars).current_dir(root);
        })
        .expect("launch")
    else {
        panic!("unexpected cancellation");
    };
    await_file(root, "ready");
    // Change the lease after the launcher checked its own identity and restore after nested
    // admission, to test the nested reader independently.
    std::fs::write(&path, serde_json::to_vec(&doc).expect("JSON")).expect("rewrite");
    std::fs::write(root.join("go"), "").expect("run nested admission");
    let _ = await_file(root, "result");
    std::fs::write(&path, intact).expect("restore");
    std::fs::write(root.join("restored"), "").expect("finishes");
    let inner = started.wait().expect("waits");
    match inner.ended {
        fast_gate_queue::Ended::Exited(status) => status.code().expect("an exit code"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn an_enclosing_lease_in_another_format_is_never_taken_on_trust() {
    let code = inside_a_damaged_lease(|doc| doc["format"] = 2.into());
    assert_eq!(code, 3);
}

#[test]
fn an_enclosing_lease_that_names_another_run_is_never_taken_on_trust() {
    let code = inside_a_damaged_lease(|doc| doc["run"] = "someone-else".into());
    assert_eq!(code, 3);
}

#[test]
fn a_nested_fallback_command_keeps_its_lease_after_starting_a_new_session() {
    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let mut q = queue(root);
    q.scopes = false;
    let mut outer = q
        .admit(
            request("outer", "p", Class::Suite, 6),
            Wait::No,
            &mut |_| {},
        )
        .expect("outer holds all suite threads");
    let (argv, vars) = helper::helper_command(root, Mode::NoWait, "inner", "p", Class::Suite, 1);
    let argv: Vec<_> = ["setsid".into(), "--wait".into()]
        .into_iter()
        .chain(argv)
        .collect();
    let fast_gate_queue::Launch::Started(started) = outer
        .launch(&argv, |cmd| {
            cmd.envs(vars);
        })
        .expect("launch")
    else {
        panic!("unexpected cancel")
    };
    assert_eq!(
        started.wait().expect("ends").ended,
        fast_gate_queue::Ended::Exited(exit_status(11))
    );
}

#[test]
fn a_nested_process_cannot_take_a_fresh_grant_after_its_group_loses_its_launcher() {
    use fast_gate_queue::machine::procs;
    use rustix::process::{Signal, pidfd_send_signal};
    use std::time::Duration;

    let _one = serial();
    let dir = tempfile::tempdir().expect("temp");
    let root = dir.path();
    let mut q = queue(root);
    q.scopes = false;
    let mut outer = q
        .admit(
            request("outer", "p", Class::Suite, 1),
            Wait::No,
            &mut |_| {},
        )
        .expect("outer leaves room for a fresh grant");
    let (argv, vars) = helper::helper_command(root, Mode::NoWait, "inner", "p", Class::Suite, 1);
    let command: Vec<_> = [
        "sh".into(),
        "-c".into(),
        r#"echo ready > ready; while [ ! -f go ]; do sleep 0.01; done;
           "$@" 2> diagnostic; echo $? > result"#
            .into(),
        "paused-inner".into(),
    ]
    .into_iter()
    .chain(argv)
    .collect();
    let fast_gate_queue::Launch::Started(started) = outer
        .launch(&command, |cmd| {
            cmd.envs(vars).current_dir(root);
        })
        .expect("launch")
    else {
        panic!("unexpected cancellation");
    };
    await_file(root, "ready");
    let launcher = procs::pin(started.pid()).expect("launcher");
    pidfd_send_signal(&launcher, Signal::KILL).expect("kill the launcher");
    assert_eq!(
        procs::exited_within(&launcher, Duration::from_secs(5)),
        Ok(true)
    );
    std::fs::write(root.join("go"), "").expect("run nested admission");
    let code = await_file(root, "result");
    let diagnostic = std::fs::read_to_string(root.join("diagnostic")).expect("diagnostic");
    let _ = started.wait();
    assert_eq!(code.trim(), "3");
    assert!(diagnostic.contains("FG8003"), "{diagnostic}");
}
