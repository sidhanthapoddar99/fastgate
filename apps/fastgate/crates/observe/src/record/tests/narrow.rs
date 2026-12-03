//! The narrow recorder on the pinned strace, behind the process crate's closed startup.

use super::*;
use crate::{Act, Base, Kernel, Outcome, Question, QuestionLog};
use fastgate_process::{ClosedPrefix, process::scope::start_recorded_prefix};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Output, Stdio},
};

/// Runs `command` in `dir` behind the closed startup and the trace `begin` makes from the
/// launch's token, and gives the command's output.
fn closed(
    dir: &Path,
    command: &[&str],
    begin: impl FnOnce(ClosedLaunch) -> Trace,
) -> (Output, Trace) {
    assert!(
        version::supported(STRACE, Instant::now() + FIXTURE_DEADLINE).unwrap(),
        "the recorder requires strace 7.0"
    );
    let scratch = tempfile::tempdir().expect("marker folder");
    let ClosedPrefix { argv, launch } =
        start_recorded_prefix(None, &scratch.path().join("ready"), &[], false)
            .expect("closed startup");
    let trace = begin(launch);
    let mut child = Command::new(&argv[0])
        .args(&argv[1..])
        .args(trace.prefix())
        .args(command)
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("start the closed command");
    child
        .stdin
        .take()
        .expect("startup pipe")
        .write_all(b"start\n")
        .expect("acknowledge the startup");
    let output = child.wait_with_output().expect("reap the closed command");
    assert!(output.status.success(), "{output:?}");
    (output, trace)
}

pub(super) fn narrow_log(dir: &Path, command: &[&str]) -> (Output, QuestionLog) {
    let (output, log) = narrow_result(dir, command);
    (output, log.expect("a complete narrow log"))
}

/// The narrow log of `command` in `dir`, or the reason the recorder refused it.
pub(super) fn narrow_result(
    dir: &Path,
    command: &[&str],
) -> (Output, Result<QuestionLog, Unkeyable>) {
    let (output, trace) = closed(dir, command, |launch| {
        Trace::narrow(dir.to_owned(), dir.to_owned(), launch).expect("narrow trace")
    });
    let log = trace.finish_narrow(output.status.code(), Instant::now() + FIXTURE_DEADLINE);
    (output, log)
}

pub(super) fn find<'a>(log: &'a QuestionLog, call: &str, path: &str) -> &'a Question {
    log.questions()
        .iter()
        .find(|question| question.call == call && question.path == Path::new(path))
        .unwrap_or_else(|| panic!("no {call} of {path} in {:#?}", log.questions()))
}

#[test]
fn a_closed_cat_logs_its_open_and_no_read() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let canonical = dir.path().canonicalize().expect("fixture folder name");
    fs::write(canonical.join("file"), "hello\n").expect("fixture file");
    let (output, trace) = closed(&canonical, &["/usr/bin/cat", "file"], |launch| {
        Trace::narrow(canonical.clone(), canonical.clone(), launch).expect("narrow trace")
    });
    assert_eq!(output.stdout, b"hello\n");
    let parsed = trace
        .finish(Instant::now() + FIXTURE_DEADLINE)
        .expect("trace reader");
    // Every read, mapping or fstat strace printed would be kept here as an access of its file.
    assert!(parsed.accesses.is_empty(), "{:#?}", parsed.accesses);
    let log = parsed
        .into_questions(output.status.code())
        .expect("a complete narrow log");
    let open = find(&log, "openat", "file");
    assert_eq!(open.act, Act::Open);
    assert_eq!(open.outcome, Outcome::Ok);
    assert_eq!(open.base, Base::Cwd(canonical.clone()));
    assert_eq!(open.kernel, Some(Kernel::Path(canonical.join("file"))));
    assert_eq!(log.questions()[0].act, Act::Exec);
    assert_eq!(log.root(), canonical);
}

#[test]
fn a_real_fchdir_moves_the_base_of_a_relative_readlink() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let canonical = dir.path().canonicalize().expect("fixture folder name");
    fs::create_dir(canonical.join("sub")).expect("fixture directory");
    fs::write(canonical.join("sub/f"), "x").expect("fixture file");
    std::os::unix::fs::symlink("f", canonical.join("sub/link")).expect("fixture link");
    let (_, log) = narrow_log(
        &canonical,
        &[
            "/usr/bin/perl",
            "-e",
            r#"opendir(my $d, "sub") or die "opendir";
               chdir($d) or die "fchdir";
               defined(readlink("link")) or die "readlink";
               open(my $f, "<", "missing/x") and die "open";"#,
        ],
    );
    let readlink = find(&log, "readlink", "link");
    assert_eq!(readlink.base, Base::Cwd(canonical.join("sub")));
    assert_eq!(readlink.outcome, Outcome::Ok);
    let fchdir = find(&log, "fchdir", "");
    assert_eq!(fchdir.base, Base::Descriptor(canonical.join("sub")));
    let missing = find(&log, "openat", "missing/x");
    assert_eq!(missing.outcome, Outcome::Error("ENOENT".into()));
    assert!(fchdir.order < readlink.order && readlink.order < missing.order);
}

#[test]
fn a_narrow_recorder_hands_out_the_log_after_its_producer_ends() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let canonical = dir.path().canonicalize().expect("fixture folder name");
    fs::write(canonical.join("file"), "hello\n").expect("fixture file");
    let mut recorder = Recorder::new(
        Policy::project(canonical.clone()),
        RunIdentity {
            run_id: "run".into(),
            target: "target".into(),
            lane: "whole".into(),
        },
    );
    recorder.narrow();
    let (output, trace) = closed(&canonical, &["/usr/bin/cat", "file"], |launch| {
        recorder
            .begin_closed(None, launch)
            .expect("tracer probe")
            .expect("host strace")
    });
    recorder.ended(trace, output.status.code(), false);
    let evidence = recorder.finish();
    let logs = evidence.questions().expect("one complete log");
    assert_eq!(logs.len(), 1);
    assert_eq!(find(&logs[0], "openat", "file").outcome, Outcome::Ok);
    assert!(evidence.inputs().is_empty());
    assert!(evidence.producers_passed());
}

/// Makes one unprivileged fanotify group, which needs `FAN_REPORT_FID`, and checks that an
/// invalid request fails. With `mark`, it also marks the fixture folder.
fn fanotify(mark: bool) -> String {
    let marked = if mark {
        r#"my $here = "."; syscall(&SYS_fanotify_mark, $fd, 1, 1, -100, $here) == 0 or die "mark: $!";"#
    } else {
        ""
    };
    format!(
        r#"require "syscall.ph";
           my $fd = syscall(&SYS_fanotify_init, 0x200, 0);
           $fd >= 0 or die "fanotify_init: $!";
           syscall(&SYS_fanotify_init, 0x7fffffff, 0) == -1 or die "an invalid group was made";
           {marked}"#
    )
}

#[test]
fn a_real_fanotify_group_keeps_the_log_until_it_is_marked() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let canonical = dir.path().canonicalize().expect("fixture folder name");
    let (_, log) = narrow_log(&canonical, &["/usr/bin/perl", "-e", &fanotify(false)]);
    assert_eq!(log.unmarked_groups(), 1);
    let (_, marked) = narrow_result(&canonical, &["/usr/bin/perl", "-e", &fanotify(true)]);
    assert_eq!(
        marked,
        Err(Unkeyable::UnsupportedOperation("fanotify_mark".into()))
    );
}

#[test]
fn a_real_unix_socket_is_reached_only_where_the_run_bound_it() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let canonical = dir.path().canonicalize().expect("fixture folder name");
    let (_, log) = narrow_log(
        &canonical,
        &[
            "/usr/bin/perl",
            "-e",
            r#"use IO::Socket::UNIX;
               my $server = IO::Socket::UNIX->new(Type => SOCK_STREAM(), Local => "srv.sock", Listen => 1)
                   or die "listen: $!";
               my $client = IO::Socket::UNIX->new(Type => SOCK_STREAM(), Peer => "srv.sock")
                   or die "connect: $!";"#,
        ],
    );
    let bind = find(&log, "bind", "srv.sock");
    assert_eq!((bind.act, &bind.outcome), (Act::Change, &Outcome::Ok));
    let (_, unbound) = narrow_result(
        &canonical,
        &[
            "/usr/bin/perl",
            "-e",
            r#"use IO::Socket::UNIX;
               IO::Socket::UNIX->new(Type => SOCK_STREAM(), Peer => "/nonexistent/fastgate.sock")
                   and die "an unbound socket answered";"#,
        ],
    );
    assert_eq!(unbound, Err(Unkeyable::Network));
}

#[test]
fn a_real_netlink_socket_refuses_the_log() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let canonical = dir.path().canonicalize().expect("fixture folder name");
    // An RTM_GETLINK dump: the kernel answers with the machine's network links.
    let (output, log) = narrow_result(
        &canonical,
        &[
            "/usr/bin/perl",
            "-e",
            r#"use Socket;
               socket(my $s, 16, SOCK_RAW, 0) or die "socket: $!";
               my $request = pack("LSSLL", 32, 18, 0x301, 1, 0) . pack("CxSlLL", 0, 0, 0, 0, 0);
               send($s, $request, 0) or die "send: $!";
               defined(recv($s, my $reply, 65536, 0)) or die "recv: $!";
               print length($reply) > 0 ? "answered\n" : "silent\n";"#,
        ],
    );
    assert_eq!(output.stdout, b"answered\n");
    assert_eq!(log, Err(Unkeyable::Network));
}
