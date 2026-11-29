//! What the planted-fault checks share: a case, Studio's verdict on a scratch copy, and fast-gate's
//! findings on it, fresh and from the cache, against findings written out by hand.

use fast_gate_lint::tool::Caching;
use fast_gate_lint::{Cache, Ctx, Finding, Fix, Level, Mode, Status, Tool, Unit, run_all};
use fast_gate_parity::scratch::Scratch;
use fast_gate_parity::studio::Studio;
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
    /// What fast-gate must report on the faulty copy, in the order of [`keys`].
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
        version: spec.version.to_owned(),
        args: Vec::new(),
    }
}

/// Studio's command: its exit code and its output.
fn run(argv: &[&str], cwd: &Path) -> (Option<i32>, String) {
    let out = Command::new(argv[0])
        .args(&argv[1..])
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .output()
        .unwrap_or_else(|e| panic!("{argv:?} does not start: {e}"));
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (out.status.code(), text)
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

/// Studio's verdict on the copy as it stands, and its raw report, which must show each of `shown`.
fn studio_agrees(case: &Case, cwd: &Path, faulty: bool, shown: &[&str]) -> String {
    let (code, text) = run(case.studio, cwd);
    let copy = if faulty { "faulty" } else { "clean" };
    assert_eq!(
        code == Some(0),
        !faulty,
        "Studio's {:?} on the {copy} copy exited {code:?}:\n{text}",
        case.studio
    );
    let (_, raw) = run(case.report, cwd);
    for text in shown {
        assert!(
            raw.contains(text),
            "{}: Studio's report lacks {text:?}:\n{raw}",
            case.unit.name
        );
    }
    raw
}

/// fast-gate's verdict and findings twice, the second from its cache; panics on any difference
/// from `want`.
fn fast_gate_agrees(case: &Case, scratch: &Scratch, cache: &Cache, want: &[Key], raw: &str) {
    let unit = unit(&case.unit);
    let status = if want.is_empty() {
        Status::Passed
    } else {
        Status::Failed
    };
    for pass in ["first", "cached"] {
        let ctx = Ctx {
            root: scratch.root(),
            project_files: scratch.files(),
            cache: Some(cache),
            mode: Mode::Check,
            threads: 2,
            limit: Duration::from_secs(600),
        };
        let got = run_all(std::slice::from_ref(&unit), ctx, 2).remove(0);
        assert_eq!(
            got.status, status,
            "{} ({pass} run): {:#?}",
            unit.name, got.problems
        );
        assert_eq!(
            keys(&got.findings),
            want,
            "{} ({pass} run); Studio's report:\n{raw}",
            unit.name
        );
        if pass == "cached" && unit.tool.caching() != Caching::None {
            assert_eq!(
                got.cached, got.files,
                "{}: an unchanged copy is answered from the cache",
                unit.name
            );
        }
    }
}

/// The case on a clean scratch copy, then with its faults planted.
pub fn check(case: &Case) {
    let studio = Studio::locate();
    let mut scratch = Scratch::copy(&studio, case.folders, case.links);
    let cache_dir = tempfile::tempdir().expect("a cache folder");
    let cache = Cache::new(cache_dir.path().to_path_buf());
    let cwd = unit(&case.unit).cwd(scratch.root());
    let raw = studio_agrees(case, &cwd, false, &[]);
    fast_gate_agrees(case, &scratch, &cache, &[], &raw);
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
    let raw = studio_agrees(case, &cwd, true, &shown);
    fast_gate_agrees(case, &scratch, &cache, &want, &raw);
}
