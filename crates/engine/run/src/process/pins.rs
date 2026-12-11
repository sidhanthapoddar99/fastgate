//! What a target's producer is started with and what its faults say, pinned so a change to how
//! producers start, retire or report shows here first:
//!
//! - the words and settings each kind of start composes, in `pins/<io>.txt`, one file per answer
//!   of "does the manager delegate `io`", because that answer adds a scope property. Every value
//!   is a fixture value, so nothing live needs masking;
//! - the fault texts, in `pins/texts.txt`;
//! - the order of the calls a start makes, on the real `systemd` and `group` units, each in a
//!   fresh process of this test binary, since retirement there touches every child of the process.
//!
//! `FASTGATE_WRITE_GOLDEN=1` writes the files again after a deliberate change.

use super::*;
use fastgate_exec::isolation::systemd::scope::{self, RunSlice};
// The home reports its start and kill faults in these words itself.
use fastgate_exec::producer::texts as home_texts;
use std::fmt::Write as _;

fn golden(name: &str, now: &str) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("src/process/pins")
        .join(name);
    if std::env::var_os("FASTGATE_WRITE_GOLDEN").is_some() {
        std::fs::create_dir_all(path.parent().expect("folder")).expect("pins folder");
        std::fs::write(&path, now).expect("write the pin");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_else(|why| {
        panic!(
            "no pin {}: {why}. Record it on unchanged code with FASTGATE_WRITE_GOLDEN=1",
            path.display()
        )
    });
    assert!(
        committed == now,
        "the pin {} changed:\n{now}",
        path.display()
    );
}

fn fixture_launcher(slice: Option<Slice>) -> Launcher {
    let env: BTreeMap<String, String> = [
        ("CARGO_TARGET_DIR", "/fixture/target"),
        ("RUSTFLAGS", "-C debuginfo=0"),
        ("CARGO_FEATURE_test-x", "1"),
        ("odd-name", "kept"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect();
    Launcher::with_log(
        Path::new("/fixture/root"),
        &["wrapper".to_owned(), "--flag".to_owned()],
        &env,
        PathBuf::from("/fixture/logs/target.log"),
        TextLog::new(std::fs::File::open("/dev/null").expect("/dev/null")),
        slice,
    )
    .with_unexported_env(vec!["CARGO_FEATURE_"])
}

fn fixture_slice() -> Slice {
    RunSlice::fixture(
        "20261210-0000-fixture",
        "app-qfixture",
        Path::new("/sys/fs/cgroup/fixture-manager/app.slice"),
    )
    .target(2)
}

fn render(out: &mut String, title: &str, launcher: &Launcher) {
    let _ = writeln!(out, "== {title}");
    let argv = ["runner".to_owned(), "--case".to_owned(), "a b".to_owned()];
    let extra = [("EXTRA".to_owned(), "x".to_owned())];
    let env = launcher.child_env(&extra);
    match launcher.command_line(&argv, env) {
        Ok(args) => {
            for word in &args.words {
                for line in word.lines() {
                    let _ = writeln!(out, "| {line}");
                }
                out.push_str("--\n");
            }
            let _ = writeln!(out, "marker {}", args.marker.display());
            for (name, value) in &args.environment {
                let _ = writeln!(out, "env {name}={value}");
            }
        }
        Err(d) => {
            let _ = writeln!(out, "error {} {}", d.code.id, d.cause);
        }
    }
    out.push('\n');
}

fn producer_snapshot() -> String {
    let mut out = String::new();
    render(&mut out, "start without a slice", &fixture_launcher(None));
    render(
        &mut out,
        "start in a slice",
        &fixture_launcher(Some(fixture_slice())),
    );
    let twice = fixture_launcher(Some(fixture_slice()));
    render(&mut out, "first of two starts in one slice", &twice);
    render(&mut out, "second of two starts in one slice", &twice);
    render(
        &mut out,
        "isolated start without a slice, with an invalid name",
        &fixture_launcher(None).with_isolated_environment(true),
    );
    let mut isolated = fixture_launcher(Some(fixture_slice())).with_isolated_environment(true);
    isolated.env.remove("odd-name");
    render(&mut out, "isolated start in a slice", &isolated);
    let mut cases = fixture_launcher(Some(fixture_slice()));
    cases.file_markers = Some(PathBuf::from("/fixture/run/case"));
    render(&mut out, "a file launch's start in a slice", &cases);
    out
}

#[test]
fn a_producer_starts_with_the_pinned_words_and_settings() {
    let io = if scope::io_available() { "io" } else { "no-io" };
    golden(&format!("{io}.txt"), &producer_snapshot());
}

fn texts_snapshot() -> String {
    let log = Path::new("/fixture/logs/target.log");
    let marker = Path::new("/fixture/logs/target.guard0");
    let lines = [
        texts::NO_EXECUTABLE.to_owned(),
        home_texts::SLICE_NOT_RETIRED.to_owned(),
        home_texts::TREE_OUTLIVED_KILL.to_owned(),
        texts::LEFT_BEHIND.to_owned(),
        texts::STARTUP_CAP.to_owned(),
        texts::BAD_ISOLATED_NAME.to_owned(),
        texts::NO_TMPDIR.to_owned(),
        texts::NATIVE_NEEDS_ALLOCATION.to_owned(),
        texts::CASES_UNPROVEN.to_owned(),
        texts::not_retired(Retire::Unknown),
        texts::not_retired(Retire::Killed),
        home_texts::not_started("cargo", "No such file or directory (os error 2)"),
        texts::marker_kept(marker, "Permission denied (os error 13)"),
        texts::not_executed("cargo", log),
        texts::unplaced("No such file or directory (os error 2)", log),
        texts::unstarted("cargo", "No such file or directory (os error 2)", log),
        texts::exit_line(Some(0), Duration::from_millis(1250)),
        texts::exit_line(None, Duration::from_millis(40)),
        fastgate_exec::process::guard::unavailable("why").cause,
        fastgate_exec::process::guard::off_warning("verified").cause,
    ];
    lines.join("\n") + "\n"
}

#[test]
fn a_producer_fault_says_the_pinned_words() {
    golden("texts.txt", &texts_snapshot());
}

/// The calls one start made, in order, for the child process that runs a call-log body.
static CALLS: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn call(what: impl Into<String>) {
    lock(&CALLS).push(what.into());
}

fn hold(dir: &Path, _: Option<Instant>) -> Result<fastgate_exec::isolation::UnitCheck, String> {
    let kind = if dir.extension().is_some_and(|ext| ext == "scope") {
        "scope"
    } else {
        "slice"
    };
    call(format!("hold {kind}"));
    Ok(Box::new(move || {
        call(format!("check {kind}"));
        Ok(())
    }))
}

fn logged_check() -> crate::machine::WorkCheck {
    Arc::new(|phase, _, authorize| {
        call(format!("{phase:?}").to_lowercase());
        let out = authorize();
        if phase == owned::WorkPhase::Handoff {
            call("released");
        }
        out
    })
}

/// Starts one producer that prints a line, then retires it, and gives the calls it made.
fn one_start(slice: Option<Slice>) -> Vec<String> {
    let folder = tempfile::tempdir().expect("a folder");
    owned::own_scratch(folder.path());
    let log = folder.path().join("target.log");
    let mut launcher = Launcher::with_log(
        folder.path(),
        &[],
        &BTreeMap::new(),
        log.clone(),
        TextLog::new(std::fs::File::create(&log).expect("the log")),
        slice,
    )
    .with_work_check(Some(logged_check()));
    launcher.hold_unit = Some(hold as HoldEvidence);
    let argv = ["/bin/sh".to_owned(), "-c".to_owned(), "echo ran".to_owned()];
    let ended = launcher
        .run(&argv, &[], Some(Duration::from_secs(30)), &mut |line| {
            call(format!("output {line}"));
            false
        })
        .expect("the producer runs");
    assert_eq!(ended.exit, Some(0));
    call(format!("finished {:?}", launcher.finish().retire));
    std::mem::take(&mut *lock(&CALLS))
}

const CHILD_ENV: &str = "FG_TEST_PRODUCER_CALLS";

/// Runs the test `name` alone in a fresh process of this binary, and fails with its output.
fn in_child(name: &str) {
    let mut command = std::process::Command::new(std::env::current_exe().expect("test binary"));
    command
        .args(["--exact", name, "--nocapture", "--test-threads", "1"])
        .env(CHILD_ENV, "1");
    let output = fastgate_base::reaper::spawn(
        command
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped()),
    )
    .expect("the child test starts")
    .wait_with_output()
    .expect("the child test ends");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{name}: {}\n{stdout}{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn a_group_producer_makes_the_pinned_calls_in_order() {
    let name = "process::pins::a_group_producer_makes_the_pinned_calls_in_order";
    if std::env::var_os(CHILD_ENV).is_none() {
        return in_child(name);
    }
    let reaper = fastgate_exec::isolation::group::reaper::Reaper::start().expect("a reaper");
    let calls = one_start(None);
    drop(reaper);
    assert_eq!(
        calls,
        [
            "preflight",
            "handoff",
            "released",
            "output ran",
            "finished Clean"
        ],
        "a group start: the gate, then the work"
    );
}

#[test]
fn a_systemd_producer_makes_the_pinned_calls_in_order() {
    use fastgate_exec::isolation::{Backend, spec::UnitSpec, systemd};
    let name = "process::pins::a_systemd_producer_makes_the_pinned_calls_in_order";
    match systemd::cgroup::manager::state() {
        Ok(true) => {}
        other => return eprintln!("{name}: skipped, no user manager makes units: {other:?}"),
    }
    if std::env::var_os(CHILD_ENV).is_none() {
        return in_child(name);
    }
    let reaper = fastgate_exec::isolation::group::reaper::Reaper::start().expect("a reaper");
    let deadline = Instant::now() + Duration::from_secs(30);
    let unit = Backend::Systemd(systemd::Driver)
        .create(
            None,
            &UnitSpec::run("producer-calls", deadline),
            &|_| Ok(()),
        )
        .expect("a run slice");
    let calls = one_start(unit.target(0));
    unit.close().expect("the run slice stops");
    drop(reaper);
    assert_eq!(
        calls,
        [
            "preflight",
            "hold slice",
            "hold scope",
            "handoff",
            "released",
            "output ran",
            "check slice",
            "check scope",
            "finished Clean"
        ],
        "a systemd start: the scope pinned and its evidence held before the gate opens"
    );
}
