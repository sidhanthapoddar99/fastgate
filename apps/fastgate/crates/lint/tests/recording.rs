//! Recording a native unit in shadow: every child it starts runs closed behind the pinned strace,
//! the version probe is a recorded unit of its own, and no verdict changes.

use crate::common::{Project, codes};
use fastgate_lint::{Control, Ctx, Log, Mode, Recording, Status, Tool, Unit, UnitResult, run_all};
use fastgate_observe::{Act, Outcome, Question, QuestionLog};
use std::path::Path;
use std::time::Duration;

mod cargo_scripts;

/// A stand-in for tsc 7 whose children each open their own file: the probe `v.cfg`, the
/// preflight `a.cfg`, and the check `b.ts`. Its check fails with a finding when it can read a
/// descriptor 9 it never opened. It names its programs by absolute path, so no search of the
/// caller's `PATH` asks about a folder the recorder must refuse.
const TSC: &str = r#"
if [ "$1" = --version ]; then /usr/bin/cat v.cfg >/dev/null; echo 'Version 7.0.2'; exit 0; fi
case "$*" in *--showConfig*) echo '{"compilerOptions":{}}'; exit 0 ;; esac
case "$*" in *--listFilesOnly*) /usr/bin/cat a.cfg >/dev/null; echo "$(pwd)/b.ts"; exit 0 ;; esac
/usr/bin/cat b.ts >/dev/null
if (/usr/bin/cat <&9) >/dev/null 2>&1; then
  echo "b.ts(1,1): error TS2322: descriptor 9 reached the tool"
  echo "$(pwd)/b.ts"
  exit 1
fi
echo "$(pwd)/b.ts"
"#;

fn project() -> (Project, Unit) {
    let p = Project::new(
        Tool::Tsc,
        &[
            ("app/b.ts", "const b = 1;\n"),
            ("app/tsconfig.json", "{}\n"),
        ],
    );
    for (name, text) in [("fake.sh", TSC), ("a.cfg", "a\n"), ("v.cfg", "v\n")] {
        p.set(name, text);
    }
    let mut unit = p.unit(Tool::Tsc, &[], &[]);
    unit.launcher = vec!["/bin/sh".into()];
    (p, unit)
}

fn run(p: &Project, unit: &Unit, recording: Option<&Recording>) -> UnitResult {
    let ctx = Ctx {
        root: p.root(),
        project_files: &p.files,
        tracked_files: &p.files,
        mode: Mode::Check,
        threads: 1,
        limit: Duration::from_secs(30),
        control: Control {
            recording,
            ..Control::default()
        },
    };
    run_all(std::slice::from_ref(unit), ctx, 1).remove(0)
}

/// A recording on the pinned tracer. Without it the test fails, never skips.
fn recording() -> Recording {
    let recording = Recording::new();
    assert_eq!(
        recording.unavailable(),
        None,
        "recording tests require strace 7.0"
    );
    recording
}

fn opened<'a>(log: &'a QuestionLog, name: &str) -> Option<&'a Question> {
    log.questions().iter().find(|question| {
        question.act == Act::Open
            && question.outcome == Outcome::Ok
            && question.path == Path::new(name)
    })
}

/// What a verdict is made of, without the time it took.
fn verdict(result: &UnitResult) -> String {
    format!(
        "{:?} {:?} {:?} files={} checked={} {:?}",
        result.status(),
        codes(result),
        result.findings(),
        result.files(),
        result.checked(),
        result.version
    )
}

#[test]
fn a_preflight_and_a_check_of_one_unit_give_one_log_holding_both() {
    let (p, unit) = project();
    let recording = recording();
    let result = run(&p, &unit, Some(&recording));
    assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
    let record = recording.take(&unit.name).expect("the unit's record");
    let log = record
        .check
        .log
        .recorded()
        .unwrap_or_else(|| panic!("{}", record.check.log.note()));
    let preflight = opened(log, "a.cfg").expect("the preflight's open");
    let check = opened(log, "b.ts").expect("the check's open");
    assert!(preflight.order < check.order, "the preflight ran first");
    let app = p.root().canonicalize().expect("root").join("app");
    assert_eq!(
        (log.root(), log.cwd()),
        (app.parent().expect("root"), app.as_path())
    );
    assert!(record.check.cost.children >= 3, "{:?}", record.check.cost);
    assert!(record.check.cost.elapsed >= record.check.cost.finish);
}

#[test]
fn the_version_probes_log_is_separate_from_the_checks() {
    let (p, unit) = project();
    let recording = recording();
    let recorded = run(&p, &unit, Some(&recording));
    let record = recording.take(&unit.name).expect("the unit's record");
    let probe = record
        .probe
        .log
        .recorded()
        .unwrap_or_else(|| panic!("{}", record.probe.log.note()));
    let check = record.check.log.recorded().expect("the check's log");
    assert!(opened(probe, "v.cfg").is_some());
    assert!(opened(probe, "a.cfg").is_none() && opened(probe, "b.ts").is_none());
    assert!(
        opened(check, "v.cfg").is_none(),
        "the probe's questions stay in its own log"
    );
    assert_eq!(record.probe.cost.children, 1);
    assert_eq!(record.version.as_deref(), Some("7.0.2"));
    assert_eq!(verdict(&recorded), verdict(&run(&p, &unit, None)));
}

#[test]
fn a_probe_retains_the_version_it_prints_even_when_the_pin_does_not_match() {
    let (p, mut unit) = project();
    unit.version = "7.0.3".to_owned();
    let recording = recording();
    let result = run(&p, &unit, Some(&recording));
    let record = recording.take(&unit.name).expect("the unit's record");
    assert_eq!(result.status(), Status::NotRun);
    assert_eq!(verdict(&result), verdict(&run(&p, &unit, None)));
    assert_eq!(record.version.as_deref(), Some("7.0.2"));
    assert!(record.probe.log.recorded().is_some());
    assert_eq!(record.check.cost.children, 0);
}

#[test]
fn a_unit_runs_unrecorded_without_the_tracer_and_its_record_says_why() {
    let (p, unit) = project();
    let recording = Recording::probed(Ok(false));
    let result = run(&p, &unit, Some(&recording));
    assert_eq!(result.status(), Status::Passed, "{:?}", result.problems());
    assert_eq!(verdict(&result), verdict(&run(&p, &unit, None)));
    let record = recording.take(&unit.name).expect("the unit's record");
    for part in [&record.probe, &record.check] {
        assert!(matches!(part.log, Log::NotRecorded(_)), "{:?}", part.log);
        assert!(
            part.log.note().starts_with("not recorded: "),
            "{}",
            part.log.note()
        );
        assert!(
            part.log.note().contains("strace 7.0"),
            "{}",
            part.log.note()
        );
        assert!(
            part.log.recorded().is_none(),
            "an unrecorded part never gives a log"
        );
    }
}

#[test]
fn verdicts_and_codes_are_the_same_with_the_recorder() {
    let formatter = Project::new(
        Tool::Oxfmt,
        &[
            ("app/.oxfmtrc.json", "{}"),
            ("app/src/a.ts", "const a = 1;\n"),
            ("app/src/b.ts", "ugly\n"),
        ],
    );
    let linter = Project::new(
        Tool::Ruff,
        &[("app/pkg/a.py", "x = 1\n"), ("app/pkg/b.py", "bad = 1\n")],
    );
    let mut pinned = linter.unit(Tool::Ruff, &["pkg"], &[]);
    pinned.version = "0.11.0".into();
    let cases = [
        (
            &formatter,
            formatter.unit(Tool::Oxfmt, &["src"], &[]),
            Status::Failed,
        ),
        (
            &linter,
            linter.unit(Tool::Ruff, &["pkg"], &[]),
            Status::Failed,
        ),
        (&linter, pinned, Status::NotRun),
    ];
    for (p, unit, status) in cases {
        same_verdict(p, &unit, status);
    }
}

/// The unit gives `status` unrecorded, and the same verdict recorded.
fn same_verdict(p: &Project, unit: &Unit, status: Status) {
    let plain = run(p, unit, None);
    let recording = recording();
    let recorded = run(p, unit, Some(&recording));
    assert_eq!(plain.status(), status, "{:?}", plain.problems());
    assert_eq!(verdict(&recorded), verdict(&plain), "{}", unit.name);
    assert!(
        recording.take(&unit.name).is_some(),
        "{} ran recorded",
        unit.name
    );
}

const FIXTURE: &str = "FG_TEST_LINT_INHERITED_DESCRIPTOR";
const SECRET: &str = "inherited-secret";

#[test]
fn an_inherited_descriptor_keeps_the_plain_capture() {
    if std::env::var_os(FIXTURE).is_some() {
        return inherited_descriptor();
    }
    let dir = tempfile::tempdir().expect("fixture folder");
    std::fs::write(dir.path().join(SECRET), "not for the tool\n").expect("secret");
    // A lock or a file a parent holds without close-on-exec reaches fastgate on descriptor 9.
    let out = std::process::Command::new("/bin/bash")
        .args(["-c", r#"exec 9<"$2"; exec "$0" --exact "$1" --nocapture"#])
        .arg(std::env::current_exe().expect("test executable"))
        .arg("recording::an_inherited_descriptor_keeps_the_plain_capture")
        .arg(dir.path().join(SECRET))
        .env(FIXTURE, "1")
        .output()
        .expect("run the fixture with an inherited descriptor");
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && text.contains("1 passed"),
        "{text}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn inherited_descriptor() {
    assert!(
        Path::new("/proc/self/fd/9").exists(),
        "the fixture holds descriptor 9"
    );
    let (p, unit) = project();
    let plain = run(&p, &unit, None);
    assert_eq!(
        plain.status(),
        Status::Failed,
        "unrecorded, the tool reads descriptor 9"
    );
    assert!(
        plain.findings()[0].message.contains("descriptor 9"),
        "{:?}",
        plain.findings()
    );
    let recording = Recording::shadow();
    let recorded = run(&p, &unit, Some(&recording));
    assert_eq!(verdict(&plain), verdict(&recorded));
    let record = recording.take(&unit.name).expect("the unit's record");
    assert!(record.check.log.note().contains("inheritable descriptor"));
}

#[test]
fn only_the_recorded_checker_gets_eof_from_the_null_device() {
    let (p, unit) = project();
    let script = |descriptor| format!("[ {descriptor} ] && ! IFS= read -r byte || exit 18\n{TSC}");
    p.set("fake.sh", &script("-p /dev/stdin"));
    let plain = run(&p, &unit, None);
    assert_eq!(plain.status(), Status::Passed);
    p.set("fake.sh", &script("/dev/stdin -ef /dev/null"));
    let recorded = run(&p, &unit, Some(&recording()));
    assert_eq!(verdict(&plain), verdict(&recorded));
}
