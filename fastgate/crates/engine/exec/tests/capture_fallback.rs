//! Run each fallback fixture in a separate test process because the subreaper owns all children.

use fastgate_base::test_wait::until;
use fastgate_exec::isolation::group::tree;
use fastgate_exec::process::capture::{Failed, Output, Session};
use nix::sys::signal::{Signal, kill};
use nix::sys::stat::Mode;
use nix::sys::wait::{Id, WaitPidFlag, waitid, waitpid};
use nix::unistd::{Pid, mkfifo};
use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Barrier, mpsc};
use std::time::Duration;

const DEADLINE: Duration = Duration::from_secs(20);

pub(super) fn in_fallback(name: &str, test: impl FnOnce(&Path)) {
    const CHILD: &str = "FASTGATE_CAPTURE_FALLBACK_TEST";
    const FOLDER: &str = "FASTGATE_CAPTURE_TEST_FOLDER";
    if std::env::var_os(CHILD).is_some_and(|value| value == name) {
        let folder = std::env::var_os(FOLDER).expect("fixture folder");
        test(Path::new(&folder));
        return;
    }
    let folder = tempfile::tempdir().expect("fixture");
    // The parent cleans up a broken launcher's escaped fixture. The capture process itself
    // relies on Session::run to become a subreaper.
    tree::become_subreaper().expect("fixture supervisor");
    let output = Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", name, "--nocapture"])
        .env(CHILD, name)
        .env(FOLDER, folder.path())
        // A folder with no bus, so no manager can be reached.
        .env("FG_TEST_MANAGER", folder.path())
        .output()
        .expect("fallback fixture ran");
    if let Ok(text) = std::fs::read_to_string(folder.path().join("helper")) {
        let pid = Pid::from_raw(text.trim().parse().expect("helper PID"));
        let flags = WaitPidFlag::WEXITED | WaitPidFlag::WNOWAIT | WaitPidFlag::WNOHANG;
        if waitid(Id::Pid(pid), flags).is_ok() {
            kill(pid, Signal::SIGKILL).expect("stop the escaped fixture");
            waitpid(pid, None).expect("reap the escaped fixture");
        }
    }
    assert!(
        output.status.success() && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn capture(session: &Session, script: &str, files: &[&Path]) -> Result<Output, Failed> {
    session.run(
        Command::new("sh")
            .args(["-c", script, "fixture"])
            .args(files),
        DEADLINE,
        1024,
    )
}

#[test]
fn fallback_reaps_a_helper_in_its_own_session_with_no_open_capture_pipes() {
    in_fallback(
        "capture_fallback::fallback_reaps_a_helper_in_its_own_session_with_no_open_capture_pipes",
        |folder| {
            assert!(
                !nix::sys::prctl::get_child_subreaper().expect("fixture subreaper setting"),
                "the capture fixture starts without subreaping"
            );
            let ready = folder.join("ready");
            let block = folder.join("block");
            let helper = folder.join("helper");
            for fifo in [&ready, &block] {
                mkfifo(fifo, Mode::S_IRUSR | Mode::S_IWUSR).expect("fixture fifo");
            }
            let session = Session::new().expect("fallback");
            let result = capture(
                &session,
                r#"
set -e
setsid -f sh -c 'printf "%s\n" "$$" > "$1"; exec 3<> "$2"; read -r line <&3' \
    escaped "$1" "$2" </dev/null >/dev/null 2>&1
cat "$1" > "$3"
printf 'clean\n'
"#,
                &[&ready, &block, &helper],
            );
            let pid = std::fs::read_to_string(helper)
                .expect("the escaped helper announced itself")
                .trim()
                .parse::<i32>()
                .expect("helper PID");
            assert!(
                !Path::new("/proc").join(pid.to_string()).exists(),
                "the capture left its escaped helper alive"
            );
            assert!(
                matches!(result, Err(Failed::Incomplete(_))),
                "a capture that had to kill an escaped helper returned {result:?}"
            );
        },
    );
}

#[test]
fn a_captured_tool_that_reads_its_input_finds_the_end_at_once() {
    in_fallback(
        "capture_fallback::a_captured_tool_that_reads_its_input_finds_the_end_at_once",
        |_| {
            let session = Session::new().expect("fallback");
            let output = capture(&session, "cat && printf done", &[]).expect("the input ended");
            assert_eq!(output.code, Some(0));
            assert_eq!(output.stdout, "done", "no start word reaches the tool");
        },
    );
}

#[test]
fn fallback_captures_in_separate_sessions_never_overlap() {
    in_fallback(
        "capture_fallback::fallback_captures_in_separate_sessions_never_overlap",
        |folder| {
            let ready = folder.join("ready");
            let fifo = folder.join("release");
            mkfifo(&fifo, Mode::S_IRUSR | Mode::S_IWUSR).expect("release fifo");
            let mut writer = OpenOptions::new()
                .read(true)
                .write(true)
                .open(&fifo)
                .expect("open release as both peers so the writer can never block");
            let first = Session::new().expect("first fallback");
            let second = Session::new().expect("independent fallback");
            let attempting = Barrier::new(2);
            std::thread::scope(|threads| {
                let first = threads.spawn(|| {
                    capture(&first, r#": > "$1"; read -r line < "$2""#, &[&ready, &fifo])
                });
                assert!(
                    fastgate_exec::isolation::poll::wait(DEADLINE, || ready.is_file()),
                    "first child started"
                );
                let (send, receive) = mpsc::sync_channel(1);
                let started = &attempting;
                let later = threads.spawn(move || {
                    started.wait();
                    send.send(capture(&second, "printf 'second\n'", &[]))
                        .expect("return the second result");
                });
                attempting.wait();
                let during_first = receive.recv_timeout(Duration::from_secs(1));
                writer.write_all(b"release\n").expect("release first");
                let first = first.join().expect("first worker").expect("first capture");
                later.join().expect("second worker");
                assert_eq!(first.code, Some(0));
                assert!(
                    matches!(during_first, Err(mpsc::RecvTimeoutError::Timeout)),
                    "second capture completed before the first was released"
                );
                let second = receive
                    .recv()
                    .expect("second result")
                    .expect("second capture");
                assert_eq!(second.stdout, "second\n");
            });
        },
    );
}

#[test]
fn fallback_refuses_to_sweep_an_uncoordinated_child() {
    in_fallback(
        "capture_fallback::fallback_refuses_to_sweep_an_uncoordinated_child",
        |_| {
            let session = Session::new().expect("fallback");
            let mut other = Command::new("sh")
                .args(["-c", "read -r line"])
                .stdin(Stdio::piped())
                .spawn()
                .expect("unrelated child");
            let result = capture(&session, "printf 'selected\\n'", &[]);
            let still_running = other.try_wait().expect("check unrelated child").is_none();
            drop(other.stdin.take());
            other.wait().expect("reap unrelated child");
            assert!(still_running, "the unrelated child was stopped");
            assert!(
                matches!(result, Err(Failed::Start(why)) if why.contains("exclusive child ownership"))
            );
        },
    );
}

/// Asks a shell `script` beside what comes next, as a look asks Git, and gives its answer later.
fn asked_beside(script: String) -> mpsc::Receiver<String> {
    let (send, answer) = mpsc::channel();
    fastgate_base::questions::beside(move || {
        let ran = fastgate_base::launch::output(Command::new("sh").args(["-c", &script]));
        let _ = send.send(String::from_utf8(ran.expect("a shell").stdout).expect("text"));
    });
    answer
}

#[test]
fn a_fallback_capture_waits_for_a_question_of_this_process() {
    in_fallback(
        "capture_fallback::a_fallback_capture_waits_for_a_question_of_this_process",
        |folder| {
            let session = Session::new().expect("fallback");
            let began = folder.join("began");
            let answer = asked_beside(format!(": > '{}'; sleep 1; echo answer", began.display()));
            until("the question", || began.exists());
            let ran = capture(&session, "echo selected", &[]).expect("the capture ran");
            assert_eq!(ran.stdout, "selected\n");
            assert_eq!(answer.recv().as_deref(), Ok("answer\n"));
        },
    );
}

/// It begins while the capture runs, and ends later than what the tool leaves behind may.
#[test]
fn a_fallback_capture_does_not_kill_a_question_that_began_beside_it() {
    in_fallback(
        "capture_fallback::a_fallback_capture_does_not_kill_a_question_that_began_beside_it",
        |folder| {
            let session = Session::new().expect("fallback");
            let (ready, asks) = (folder.join("ready"), folder.join("asks"));
            std::thread::scope(|threads| {
                let script = r#": > "$1"; until [ -e "$2" ]; do sleep 0.01; done; echo selected"#;
                let ran = threads.spawn(|| capture(&session, script, &[&ready, &asks]));
                until("the capture's tool", || ready.exists());
                let began = format!(": > '{}'; sleep 4; echo answer", asks.display());
                let answer = asked_beside(began);
                let ran = ran.join().expect("its thread").expect("the capture ran");
                assert_eq!(ran.stdout, "selected\n");
                assert_eq!(answer.recv().as_deref(), Ok("answer\n"));
            });
        },
    );
}

#[test]
fn a_second_capture_can_lose_admission_after_preflight() {
    use fastgate_diag::{Diagnostic, codes};
    use std::sync::Mutex;
    use std::time::Instant;

    in_fallback(
        "capture_fallback::a_second_capture_can_lose_admission_after_preflight",
        |folder| {
            let session = Session::new().expect("session");
            let first = folder.join("first");
            let later = folder.join("later");
            capture(&session, r#": > "$1""#, &[&first]).expect("first payload");
            let checks = Mutex::new(Vec::new());
            let check =
                |phase: fastgate_exec::process::owned::WorkPhase,
                 deadline: Option<Instant>,
                 allow: &mut dyn FnMut() -> fastgate_diag::Result<()>| {
                    assert!(first.is_file() && !later.exists());
                    let mut seen = checks.lock().unwrap();
                    seen.push((phase, deadline.expect("one producer deadline")));
                    if seen.len() == 1 {
                        allow()
                    } else {
                        Err(Box::new(Diagnostic::error(
                            &codes::queue::FLOOR_BROKEN,
                            "fixture reserve fell",
                        )))
                    }
                };
            let result = session.run_checked(
                Command::new("sh")
                    .args(["-c", r#": > "$1""#, "fixture"])
                    .arg(&later),
                DEADLINE,
                1024,
                Some(&check),
            );
            assert!(
                matches!(result, Err(Failed::Refused(d)) if d.code.id == codes::queue::FLOOR_BROKEN.id)
            );
            let seen = checks.into_inner().unwrap();
            assert_eq!(seen.len(), 2);
            // The time it took to place the command is not the command's own.
            let placed = seen[1].1.checked_duration_since(seen[0].1);
            assert!(placed.is_some_and(|took| took < DEADLINE), "{placed:?}");
            assert_eq!(
                seen[0].0,
                fastgate_exec::process::owned::WorkPhase::Preflight
            );
            assert_eq!(seen[1].0, fastgate_exec::process::owned::WorkPhase::Handoff);
            assert!(!later.exists(), "a refused producer reached its payload");
        },
    );
}
