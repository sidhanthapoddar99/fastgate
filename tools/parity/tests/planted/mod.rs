//! What the planted-fault checks share: a case, Studio's verdict on a scratch copy, and fastgate's
//! findings on it, against findings written out by hand.

mod typecheck;

use fastgate_lint::{Control, Ctx, Finding, Fix, Level, Mode, Status, Tool, Unit, run_all};
use fastgate_parity::reference;
use fastgate_parity::runtime::{capture_session, test_threads};
use fastgate_parity::scratch::Scratch;
use fastgate_parity::studio::Studio;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// One unit as the cases write it, before it becomes a [`Unit`].
pub struct Spec {
    pub name: &'static str,
    pub tool: Tool,
    pub root: &'static str,
    pub paths: &'static [&'static str],
    pub launcher: &'static [&'static str],
    pub executable: &'static str,
    pub args: &'static [&'static str],
    pub version: &'static str,
}

pub struct Case {
    pub folders: &'static [&'static str],
    pub links: &'static [&'static str],
    pub unit: Spec,
    /// Studio's command, run from the unit's root, as its lint or typecheck rung runs it.
    pub studio: &'static [&'static str],
    /// The same command with the tool's report flag, whose raw text must hold each literal's proof.
    pub report: &'static [&'static str],
    /// The planted files, each a path from the project root and its text.
    pub faults: &'static [(&'static str, &'static str)],
    /// What fastgate must report on the faulty copy, in the order of [`keys`].
    pub found: &'static [Lit],
}

/// One expected finding: file, line, column, rule, level, fix and message, then the text of
/// Studio's raw report it was written from, which must be there.
pub type Lit = (
    &'static str,
    Option<u32>,
    Option<u32>,
    &'static str,
    Level,
    Fix,
    &'static str,
    &'static str,
);

type Key = (
    Option<String>,
    Option<u32>,
    Option<u32>,
    Option<String>,
    Level,
    Fix,
    String,
);

fn unit(spec: &Spec) -> Unit {
    let owned = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
    Unit {
        name: spec.name.to_owned(),
        tool: spec.tool,
        root: spec.root.to_owned(),
        paths: owned(spec.paths),
        launcher: owned(spec.launcher),
        executable: Some(spec.executable.into()),
        version: spec.version.to_owned(),
        project_file: None,
        args: owned(spec.args),
    }
}

fn run(argv: &[&str], cwd: &Path, label: &str, exit: i32) -> String {
    let mut command = Command::new(argv[0]);
    command
        .args(&argv[1..])
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0");
    let out = reference::run(&mut command, label, exit).unwrap_or_else(|error| panic!("{error}"));
    out.stdout + &out.stderr
}

fn order(a: &Key, b: &Key) -> std::cmp::Ordering {
    (&a.0, a.1, a.2, &a.3, &a.6).cmp(&(&b.0, b.1, b.2, &b.3, &b.6))
}

fn keys(findings: &[Finding]) -> Vec<Key> {
    let mut k: Vec<Key> = findings
        .iter()
        .map(|f| {
            (
                f.file.clone(),
                f.line,
                f.column,
                f.rule.clone(),
                f.level,
                f.fix,
                f.message.clone(),
            )
        })
        .collect();
    k.sort_by(order);
    k
}

fn literal(found: &[Lit]) -> Vec<Key> {
    let k: Vec<Key> = found
        .iter()
        .map(|(file, line, column, rule, level, fix, message, _)| {
            (
                Some((*file).to_owned()),
                *line,
                *column,
                Some((*rule).to_owned()),
                *level,
                *fix,
                (*message).to_owned(),
            )
        })
        .collect();
    let mut sorted = k.clone();
    sorted.sort_by(order);
    assert_eq!(k, sorted, "the literals are written in key order");
    k
}

/// Both native invocations must agree with the expected exit on the clean and faulty copies.
fn studio_agrees(case: &Case, cwd: &Path, faulty: bool, shown: &[&str]) {
    let expected = i32::from(faulty);
    let label = case.unit.name;
    run(
        case.studio,
        cwd,
        &format!("{label} Studio command"),
        expected,
    );
    let raw = run(
        case.report,
        cwd,
        &format!("{label} Studio report"),
        expected,
    );
    for (index, text) in shown.iter().enumerate() {
        assert!(
            raw.contains(text),
            "{label}: Studio's report lacks expected finding {}",
            index + 1
        );
    }
}

/// Compare fastgate's verdict and findings against the independent native expectations.
fn fastgate_agrees(case: &Case, scratch: &Scratch, want: &[Key]) {
    let unit = unit(&case.unit);
    let status = if want.is_empty() {
        Status::Passed
    } else {
        Status::Failed
    };
    let threads = test_threads().min(2);
    let session = capture_session().expect("the fastgate checker guard");
    let ctx = Ctx {
        root: scratch.root(),
        project_files: scratch.files(),
        tracked_files: scratch.files(),
        mode: Mode::Check,
        threads,
        limit: Duration::from_secs(600),
        control: Control {
            session: Some(&session),
            ..Control::default()
        },
    };
    let got = run_all(std::slice::from_ref(&unit), ctx, threads).remove(0);
    let codes: Vec<_> = got.problems().iter().map(|d| d.code.id).collect();
    assert_eq!(got.status(), status, "{}: {codes:?}", unit.name);
    assert!(
        keys(got.findings()) == want,
        "{}: fastgate's findings differ from the native expectations",
        unit.name
    );
}

/// The case on a clean scratch copy, then with its faults planted.
pub fn check(case: &Case) {
    let studio = Studio::locate();
    let mut scratch = Scratch::copy(&studio, case.folders, case.links);
    let typecheck = if matches!(case.unit.tool, Tool::Mypy | Tool::Tsc) {
        typecheck::Check::prepare(case, &scratch)
    } else {
        None
    };
    let cwd = unit(&case.unit).cwd(scratch.root());
    studio_agrees(case, &cwd, false, &[]);
    fastgate_agrees(case, &scratch, &[]);
    if let Some(cli) = &typecheck {
        cli.agrees(case, scratch.root(), &[]);
    }
    for (path, text) in case.faults {
        scratch.plant(path, text);
    }
    let want = literal(case.found);
    assert!(
        !want.is_empty(),
        "{}: a faulty copy has findings",
        case.unit.name
    );
    let shown: Vec<&str> = case.found.iter().map(|l| l.7).collect();
    studio_agrees(case, &cwd, true, &shown);
    fastgate_agrees(case, &scratch, &want);
    if let Some(cli) = &typecheck {
        cli.agrees(case, scratch.root(), &want);
    }
}
