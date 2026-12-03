//! The recorded start against the pinned strace: a child the tracer cannot start still gives the
//! capture it gives unrecorded.

use super::*;
use crate::process::{Launch, Role, run};
use crate::run::{Control, ReportBudget};
use fastgate_observe::TRACER;
use std::fs;
use std::os::unix::fs::PermissionsExt;

mod limits;

fn recording() -> Recording {
    let recording = Recording::new();
    assert_eq!(
        recording.unavailable(),
        None,
        "recording tests require strace 7.0 at {TRACER}"
    );
    recording
}

/// Runs `argv` in `dir` with and without the recorder, and gives both captures and the record.
fn both(
    dir: &Path,
    argv: &[&str],
) -> (
    Result<Output, Failed>,
    Result<Output, Failed>,
    crate::UnitRecord,
) {
    both_with_budget(dir, argv, fastgate_process::process::capture::MAX_OUTPUT)
}

fn both_with_budget(
    dir: &Path,
    argv: &[&str],
    bytes: usize,
) -> (
    Result<Output, Failed>,
    Result<Output, Failed>,
    crate::UnitRecord,
) {
    both_with_limit(dir, argv, bytes, Duration::from_secs(20))
}

fn both_with_limit(
    dir: &Path,
    argv: &[&str],
    bytes: usize,
    limit: Duration,
) -> (
    Result<Output, Failed>,
    Result<Output, Failed>,
    crate::UnitRecord,
) {
    let argv: Vec<String> = argv.iter().map(|word| (*word).to_owned()).collect();
    let launch = || Launch {
        argv: &argv,
        cwd: dir,
        cores: 1,
        limit,
        checker_arg: None,
        cargo_bookkeeping: false,
        target: Target {
            unit: "unit",
            root: dir,
            role: Role::Check,
        },
    };
    let budget = ReportBudget::new(bytes, 1);
    let plain = run(
        launch(),
        |_| {},
        Control {
            report_budget: Some(&budget),
            ..Control::default()
        },
    );
    let recording = recording();
    let budget = ReportBudget::new(bytes, 1);
    let control = Control {
        recording: Some(&recording),
        report_budget: Some(&budget),
        ..Control::default()
    };
    let recorded = {
        let _record = recording.begin("unit");
        run(launch(), |_| {}, control)
    };
    let record = recording.take("unit").expect("the child was noted");
    (plain, recorded, record)
}

#[test]
fn a_missing_program_fails_to_start_as_it_does_unrecorded() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let (plain, recorded, record) = both(dir.path(), &["fastgate-no-such-tool"]);
    assert!(matches!(plain, Err(Failed::Start(_))), "{plain:?}");
    assert!(matches!(recorded, Err(Failed::Start(_))), "{recorded:?}");
    let note = record.check.log.note();
    assert!(
        note.starts_with("not recorded: the tracer could not start the program"),
        "{note}"
    );
    assert_eq!(record.check.cost.children, 1);
}

#[test]
fn a_script_with_no_interpreter_line_runs_as_it_does_unrecorded() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let script = dir.path().join("plain-script");
    fs::write(&script, "echo ran\n").expect("script");
    fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("mode");
    let (plain, recorded, record) = both(dir.path(), &["./plain-script"]);
    let output = |result: Result<Output, Failed>| {
        let output = result.expect("the script ran");
        (output.code, output.stdout, output.stderr)
    };
    let plain = output(plain);
    assert_eq!(plain, (Some(0), "ran\n".to_owned(), String::new()));
    assert_eq!(output(recorded), plain);
    assert!(matches!(record.check.log, crate::Log::NotRecorded(_)));
}

#[test]
fn a_failed_traced_exec_does_not_charge_the_tool_output_budget() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let script = dir.path().join("plain-script");
    for limit in [4, 1024] {
        fs::write(&script, format!("printf '%0{limit}d' 0\n")).expect("script");
        fs::set_permissions(&script, fs::Permissions::from_mode(0o755)).expect("mode");
        let (plain, recorded, record) = both_with_budget(dir.path(), &["./plain-script"], limit);
        let plain = plain.expect("plain completed at the limit");
        let recorded = recorded.expect("fallback completed at the same limit");
        assert_eq!(plain.stdout.len(), limit);
        assert_eq!(recorded.stdout, plain.stdout);
        assert_eq!(recorded.code, plain.code);
        assert!(matches!(record.check.log, crate::Log::NotRecorded(_)));
    }
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[test]
fn an_unusable_tracer_runs_the_tool_once_without_recording() {
    if std::env::var_os("FG_TEST_LINT_PTRACE_DENIED").is_some() {
        return check_startup_fallback("PTRACE_O_EXITKILL");
    }
    let dir = tempfile::tempdir().expect("fixture folder");
    let filter = dir.path().join("deny-ptrace.bpf");
    fs::write(&filter, deny_ptrace()).expect("seccomp filter");
    let output = Command::new("/usr/bin/setpriv")
        .args(["--no-new-privs", "--seccomp-filter"])
        .arg(filter)
        .arg(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "process::traced::tests::an_unusable_tracer_runs_the_tool_once_without_recording",
        ])
        .env("FG_TEST_LINT_PTRACE_DENIED", "1")
        .output()
        .expect("test with ptrace denied only in its own process tree");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_tracer_that_cannot_open_its_sink_runs_the_tool_once_without_recording() {
    const DENIED: &str = "FG_TEST_LINT_TRACE_SINK_DENIED";
    if std::env::var_os(DENIED).is_some() {
        use rustix::process::{DumpableBehavior, set_dumpable_behavior};
        set_dumpable_behavior(DumpableBehavior::NotDumpable).expect("hide the private sink");
        return check_startup_fallback("Can't fopen '/proc/");
    }
    let output = Command::new(std::env::current_exe().expect("test binary"))
        .args(["--exact", "process::traced::tests::a_tracer_that_cannot_open_its_sink_runs_the_tool_once_without_recording"])
        .env(DENIED, "1")
        .output()
        .expect("test with the sink inaccessible to strace");
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && text.contains("1 passed"),
        "{text}{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
fn deny_ptrace() -> Vec<u8> {
    #[cfg(target_arch = "x86_64")]
    const PTRACE: u32 = 101;
    #[cfg(target_arch = "aarch64")]
    const PTRACE: u32 = 117;
    let rules: [(u16, u8, u8, u32); 4] = [
        (0x20, 0, 0, 0),          // Load the syscall number.
        (0x15, 0, 1, PTRACE),     // Skip the denial for every other syscall.
        (0x06, 0, 0, 0x50001),    // Return EPERM.
        (0x06, 0, 0, 0x7fff0000), // Allow.
    ];
    let mut filter = Vec::new();
    for (code, yes, no, value) in rules {
        filter.extend(code.to_ne_bytes());
        filter.extend([yes, no]);
        filter.extend(value.to_ne_bytes());
    }
    filter
}

fn check_startup_fallback(why: &str) {
    let dir = tempfile::tempdir().expect("fixture folder");
    let (plain, recorded, record) = both_with_budget(
        dir.path(),
        &["/bin/sh", "-c", "echo ran >> did-run; echo ran"],
        4,
    );
    let plain = plain.expect("plain tool succeeds without the tracer");
    let recorded = recorded.expect("tool is attempted without the tracer");
    assert_eq!((plain.code, plain.stdout.as_str()), (Some(0), "ran\n"));
    assert_eq!((recorded.code, recorded.stdout), (plain.code, plain.stdout));
    assert_eq!(
        fs::read_to_string(dir.path().join("did-run")).unwrap(),
        "ran\nran\n"
    );
    let note = record.check.log.note();
    assert!(
        note.starts_with("not recorded: ") && note.contains(why),
        "{note}"
    );
}

#[test]
fn actual_tool_output_cannot_use_the_tracer_diagnostic_allowance() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let (plain, recorded, record) =
        both_with_budget(dir.path(), &["/bin/sh", "-c", "echo 1234"], 4);
    assert!(matches!(plain, Err(Failed::Incomplete(_))), "{plain:?}");
    assert!(
        matches!(recorded, Err(Failed::Incomplete(_))),
        "{recorded:?}"
    );
    assert!(matches!(record.check.log, crate::Log::Refused(_)));
}

#[test]
fn a_child_that_completes_gives_its_log_and_the_same_capture() {
    let dir = tempfile::tempdir().expect("fixture folder");
    fs::write(dir.path().join("input"), "bytes\n").expect("input");
    let (plain, recorded, record) = both(dir.path(), &["/usr/bin/cat", "input"]);
    let plain = plain.expect("plain capture");
    let recorded = recorded.expect("recorded capture");
    assert_eq!(
        (recorded.code, &recorded.stdout, &recorded.stderr),
        (plain.code, &plain.stdout, &plain.stderr)
    );
    let log = record.check.log.recorded().expect("a complete log");
    assert!(
        log.questions()
            .iter()
            .any(|question| question.path == Path::new("input")),
        "{log:#?}"
    );
    assert!(record.check.cost.elapsed >= record.check.cost.finish);
}

#[test]
fn a_child_with_strace_like_stderr_is_never_run_twice() {
    let dir = tempfile::tempdir().expect("fixture folder");
    let script =
        format!("echo ran >> did-run; echo '{TRACER}: Cannot find executable x' >&2; exit 1");
    let (_, recorded, _) = both(dir.path(), &["/bin/sh", "-c", &script]);
    assert_eq!(recorded.expect("child ran").code, Some(1));
    assert_eq!(
        fs::read_to_string(dir.path().join("did-run")).expect("run count"),
        "ran\nran\n",
        "one plain run and one recorded run"
    );
}

#[test]
fn a_refusal_reads_as_words() {
    assert_eq!(reason(&Unkeyable::IncompleteTrace), "incomplete trace");
    assert_eq!(
        reason(&Unkeyable::UnsupportedOperation("ioctl".into())),
        "unsupported operation: ioctl"
    );
    assert_eq!(
        reason(&Unkeyable::UnknownRoot("/opt/x".into())),
        "unknown root: /opt/x"
    );
}
