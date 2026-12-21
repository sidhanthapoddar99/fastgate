//! A refused or lost systemd slice launch must not hold the machine's threads.

use super::*;
use crate::common::{assert_json_exit, code, conforms, guard_off, stderr, stdout, write_script};

/// `fastgate queue exec` of `run` on every thread the machine has.
fn exec(s: &Sample, run: &str) -> Command {
    let threads = fastgate_queue::machine::own_threads().expect("fixture threads");
    let mut cmd = s.command();
    cmd.args(["queue", "exec", "--json", "--edit", "--run", run])
        .args(["--threads", &threads.to_string()])
        .args(["--memory", EXEC_FIXTURE_MEMORY]);
    cmd
}

const LOST_ANSWER: &str = "echo 'Call failed: Connection timed out' >&2; exit 1";

/// A `PATH` with a `busctl` in front that runs `script` instead of reaching systemd.
fn busctl_path(s: &Sample, script: &str) -> std::ffi::OsString {
    let shim = s.home.path().join("bin/busctl");
    std::fs::create_dir_all(shim.parent().expect("shim folder")).expect("shim folder");
    write_script(&shim, &format!("#!/bin/sh\n{script}\n"));
    let mut path = shim.parent().expect("shim folder").as_os_str().to_owned();
    path.push(":");
    path.push(std::env::var_os("PATH").expect("PATH"));
    path
}

fn exec_with_busctl(s: &Sample, run: &str, script: &str) -> Command {
    let mut cmd = exec(s, run);
    cmd.env("PATH", busctl_path(s, script)).args(["--", "true"]);
    cmd
}

/// Starts `cmd` with no streams of the test's own, so nothing it leaves behind holds them.
fn start(cmd: &mut Command) -> std::process::Child {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn fastgate")
}

/// What `read` gives once it gives anything.
#[track_caller]
fn eventually<T>(what: &str, mut read: impl FnMut() -> Option<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(value) = read() {
            return value;
        }
        assert!(Instant::now() < end, "{what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn written(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.ends_with('\n').then(|| text.trim().to_owned())
}

fn active(unit: &str) -> bool {
    let state = Command::new("systemctl")
        .args(["--user", "is-active", "--", unit])
        .output()
        .expect("ask systemd");
    stdout(&state).trim() == "active"
}

/// Runs `next` on every thread and expects it to end well within `limit`.
#[track_caller]
fn threads_are_free(next: &mut Command, limit: Duration) {
    let began = Instant::now();
    assert_json_exit(&next.output().expect("next run"), 0);
    assert!(began.elapsed() < limit, "took {:?}", began.elapsed());
}

#[test]
fn a_refused_slice_launch_frees_threads_and_reports_systemds_reason() {
    if guard_off() {
        return;
    }
    let s = sample();
    let reason = "Value specified in CPUWeight is out of range";
    let script = format!("echo 'Call failed: {reason}' >&2; exit 1");
    let refused = exec_with_busctl(&s, "refused", &script).output();
    let doc = assert_json_exit(&refused.expect("refused run"), 3).to_string();
    assert!(doc.contains("FG8011") && doc.contains(reason), "{doc}");

    let mut next = exec(&s, "after-refused");
    next.args(["--no-wait", "--", "true"]);
    threads_are_free(&mut next, Duration::from_secs(5));
}

#[test]
fn a_lost_answer_is_explained_in_queue_status_and_settled_by_cancel() {
    if guard_off() {
        return;
    }
    let s = sample();
    let lost = exec_with_busctl(&s, "lost-answer", LOST_ANSWER).output();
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
    threads_are_free(&mut next, Duration::from_secs(5));
}

#[test]
fn a_starter_killed_between_claim_and_request_frees_threads() {
    if guard_off() {
        return;
    }
    let s = sample();
    let pid_file = s.home.path().join("shim.pid");
    let script = r#"echo "$$" > "$FG_SHIM_PID"; exec sleep 60"#;
    let mut starter =
        start(exec_with_busctl(&s, "killed-mid-submit", script).env("FG_SHIM_PID", &pid_file));
    let shim = eventually("busctl shim was never reached", || written(&pid_file));

    // Kill the owner, and the blocked shim so no request is ever sent to systemd.
    let _ = starter.kill();
    let _ = starter.wait();
    crate::common::tidy(shim.parse().expect("shim PID"));

    eventually("the lost launch is never named", || {
        stdout(&s.run(&["queue"]))
            .contains("fastgate queue cancel killed-mid-submit")
            .then_some(())
    });
    // The waiting run settles the lost launch by itself.
    let mut next = exec(&s, "after-killed");
    next.args(["--", "true"]);
    threads_are_free(&mut next, Duration::from_secs(30));
}

#[test]
fn a_request_sent_after_its_starter_died_still_counts_and_leaves_no_slice() {
    if guard_off() {
        return;
    }
    let s = sample();
    let (asked, release) = (s.home.path().join("asked"), s.home.path().join("release"));
    let script = r#"real=$(PATH=${PATH#*:} command -v busctl)
for word do case $word in *.slice) echo "$word" > "$FG_ASKED";; esac; done
until [ -e "$FG_RELEASE" ]; do sleep 0.02; done
exec "$real" "$@""#;
    let mut starter = start(
        exec_with_busctl(&s, "late", script)
            .env("FG_ASKED", &asked)
            .env("FG_RELEASE", &release),
    );
    let unit = eventually("busctl shim was never reached", || written(&asked));
    let _ = starter.kill();

    // The starter is not reaped yet, and its request can still be sent, so nothing is settled.
    let status = eventually("the open request is never named", || {
        Some(stdout(&s.run(&["queue"])))
            .filter(|status| status.contains("its request to systemd has not ended"))
    });
    assert!(!status.contains("queue cancel late"), "{status}");
    let cancel = s.run(&["queue", "cancel", "--json", "late"]);
    let doc = assert_json_exit(&cancel, 3).to_string();
    assert!(
        doc.contains("FG8015") && doc.contains("request to systemd, has not ended"),
        "{doc}"
    );
    let _ = starter.wait();

    let mut next = start(exec(&s, "after-late").args(["--", "true"]));
    std::thread::sleep(Duration::from_secs(1));
    let early = next.try_wait().expect("next run");
    std::fs::write(&release, "").expect("let the request go");
    assert_eq!(early, None, "the request could still be sent");
    let ended = eventually("the next run never started", || {
        next.try_wait().expect("next run")
    });
    assert!(ended.success(), "{ended}");
    assert!(!active(&unit), "{unit} was left behind");
}

#[test]
fn a_run_that_does_not_wait_settles_a_lost_answer_for_the_next_one() {
    if guard_off() {
        return;
    }
    let s = sample();
    let submit = format!(
        r#"test "$7" = StartTransientUnit || exit 2
echo "$9" > "$HOME/submitted"
{LOST_ANSWER}"#
    );
    let lost = exec_with_busctl(&s, "lost-answer", &submit).output();
    assert_json_exit(&lost.expect("lost-answer run"), 3);
    let no_wait = |run| {
        let mut cmd = exec(&s, run);
        cmd.args(["--no-wait", "--", "true"]);
        cmd
    };
    // A no-wait caller gives cleanup a bounded chance to ask the manager.
    // A lost reply keeps the charge. Only confirmed absence frees the next run.
    let query = r#"
test "$7" = GetUnit && read -r unit < "$HOME/submitted" && test "$9" = "$unit" || exit 2
echo "$2" >> "$HOME/probes"
"#;
    let absent = r#"echo "Call failed: Unit $unit not loaded." >&2; exit 1"#;
    let probes = s.home.path().join("probes");
    for (run, answer, count) in [("unconfirmed", LOST_ANSWER, 1), ("refused", absent, 2)] {
        let script = format!("{query}{answer}");
        let refused = no_wait(run)
            .env("PATH", busctl_path(&s, &script))
            .output()
            .expect("refused run");
        let doc = assert_json_exit(&refused, 3).to_string();
        assert!(doc.contains("FG8004"), "{doc}");
        let seen = std::fs::read_to_string(&probes).unwrap();
        assert_eq!(seen.lines().count(), count, "one probe per refusal: {seen}");
    }
    threads_are_free(&mut no_wait("next"), Duration::from_secs(5));
}

#[test]
fn a_project_cancel_settles_its_lost_answers() {
    if guard_off() {
        return;
    }
    let s = sample();
    let lost = exec_with_busctl(&s, "lost-answer", LOST_ANSWER).output();
    assert_json_exit(&lost.expect("lost-answer run"), 3);
    let (doc, _) = s.json(&["queue"]);
    let project = doc["queue"]["running"][0]["project"]
        .as_str()
        .expect("project");
    let (doc, out) = s.json(&["queue", "cancel", "--project", project]);
    assert_eq!(code(&out), 0, "{doc:#}\n{}", stderr(&out));

    let mut next = exec(&s, "after-cancel");
    next.args(["--no-wait", "--", "true"]);
    threads_are_free(&mut next, Duration::from_secs(5));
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
PATH=$FG_SHIM "$FG_BIN" queue exec --run child --edit --threads 1 --memory 16MiB -- true
echo "$?" > "$FG_NESTED"
exec sleep 60"#;
    let mut parent = exec(&s, "parent");
    parent
        .args(["--", "/bin/sh", "-c", script])
        .env("FG_PLACED", &placed)
        .env("FG_NESTED", &nested)
        .env("FG_SHIM", busctl_path(&s, LOST_ANSWER))
        .env("FG_BIN", s.command().get_program());
    let mut starter = start(&mut parent);
    assert_eq!(eventually("no nested run", || written(&nested)), "3");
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
        threads_are_free(&mut next, Duration::from_secs(30));
    }
    assert!(!active(unit), "{unit} was left behind");
}
