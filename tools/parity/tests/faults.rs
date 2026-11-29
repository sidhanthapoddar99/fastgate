//! Lint and typecheck parity on planted faults: for each of Studio's tools, a scratch copy of one
//! unit is checked by Studio's own command and by fast-gate, clean and then with one planted
//! fault, and both must find the same thing.
//!
//! Studio's command decides pass or fail by its exit code. Its findings are read from the same
//! command with the tool's report flag added, so what is compared is how fast-gate chooses, splits
//! and caches the files against the tool walking the folder itself. The Python commands run the
//! virtual environment's tool directly, not through `uv run`, because `uv run` may sync the
//! environment, and the copy links Studio's.

use fast_gate_lint::parse::{Output, read};
use fast_gate_lint::{Cache, Ctx, Finding, Mode, Status, Tool, Unit, run_all};
use fast_gate_parity::scratch::Scratch;
use fast_gate_parity::studio::Studio;
use std::path::Path;
use std::process::Command;
use std::time::Duration;

struct Case {
    tool: Tool,
    folders: &'static [&'static str],
    links: &'static [&'static str],
    unit: Unit,
    /// Studio's command, run from `unit.root`, as its lint or typecheck rung runs it.
    studio: &'static [&'static str],
    /// The same command with the tool's report flag.
    report: &'static [&'static str],
    fault: (&'static str, &'static str),
}

fn unit(
    name: &str,
    tool: Tool,
    root: &str,
    paths: &[&str],
    launcher: &[&str],
    version: &str,
) -> Unit {
    let owned = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect();
    Unit {
        name: name.to_owned(),
        tool,
        root: root.to_owned(),
        paths: owned(paths),
        launcher: owned(launcher),
        version: version.to_owned(),
        args: Vec::new(),
    }
}

const PY: &[&str] = &["apps/platform-api"];
const PY_LINKS: &[&str] = &["apps/platform-api/.venv"];
/// web-admin and what its types import: web-shared, and the contracts web-shared reads.
const JS: &[&str] = &[
    "apps/web-admin",
    "apps/packages/web-shared",
    "apps/packages/contracts",
    "apps/packages/document-abi",
];
const JS_LINKS: &[&str] = &[
    "apps/web-admin/node_modules",
    "apps/packages/web-shared/node_modules",
    "scripts/node_modules",
];
const OXLINT: &[&str] = &["bun", "--bun", "node_modules/.bin/oxlint"];
const OXFMT: &[&str] = &["bun", "--bun", "run", "./scripts/node_modules/.bin/oxfmt"];
/// The files Studio's oxfmt step checks in web-admin, from the project root.
const GLOB: &str = "apps/web-admin/**/*.{ts,tsx,mts,cts}";
const TSC: &[&str] = &["bun", "--bun", "node_modules/.bin/tsc"];

fn run(argv: &[&str], cwd: &Path) -> Output {
    let out = Command::new(argv[0])
        .args(&argv[1..])
        .current_dir(cwd)
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .output()
        .unwrap_or_else(|e| panic!("{argv:?} does not start: {e}"));
    Output {
        code: out.status.code(),
        stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
        stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
    }
}

type Key = (
    Option<String>,
    Option<u32>,
    Option<u32>,
    Option<String>,
    String,
);

fn keys(findings: &[Finding]) -> Vec<Key> {
    let mut k: Vec<Key> = findings
        .iter()
        .map(|f| {
            (
                f.file.clone(),
                f.line,
                f.column,
                f.rule.clone(),
                f.message.clone(),
            )
        })
        .collect();
    k.sort();
    k
}

/// Studio's verdict and findings, then fast-gate's twice (the second from its cache), on the
/// copy as it stands; panics on any difference.
fn compare(case: &Case, scratch: &Scratch, cache: &Cache, faulty: bool) -> usize {
    let cwd = case.unit.cwd(scratch.root());
    let studio = run(case.studio, &cwd);
    assert_eq!(
        studio.code == Some(0),
        !faulty,
        "Studio's {:?} on the {} copy exited {:?}:\n{}{}",
        case.studio,
        if faulty { "faulty" } else { "clean" },
        studio.code,
        studio.stdout,
        studio.stderr
    );
    let place = fast_gate_lint::finding::Place {
        root: scratch.root(),
        cwd: &cwd,
    };
    let expected = read(case.tool, Mode::Check, &run(case.report, &cwd), place)
        .unwrap_or_else(|e| panic!("Studio's report for {} is unreadable: {e}", case.unit.name));
    for pass in ["first", "cached"] {
        let ctx = Ctx {
            root: scratch.root(),
            project_files: scratch.files(),
            cache: Some(cache),
            mode: Mode::Check,
            threads: 2,
            limit: Duration::from_secs(600),
        };
        let got = run_all(std::slice::from_ref(&case.unit), ctx, 2).remove(0);
        let want = if faulty {
            Status::Failed
        } else {
            Status::Passed
        };
        assert_eq!(
            got.status, want,
            "{} ({pass} run): {:#?}",
            case.unit.name, got.problems
        );
        assert_eq!(
            keys(&got.findings),
            keys(&expected),
            "{} ({pass} run)",
            case.unit.name
        );
        if pass == "cached" && case.tool.scope() == fast_gate_lint::Scope::File {
            assert_eq!(
                got.cached, got.files,
                "{}: an unchanged copy is answered from the cache",
                case.unit.name
            );
        }
    }
    expected.len()
}

fn check(case: Case) {
    let studio = Studio::locate();
    let mut scratch = Scratch::copy(&studio, case.folders, case.links);
    let cache_dir = tempfile::tempdir().expect("a cache folder");
    let cache = Cache::new(cache_dir.path().to_path_buf());
    compare(&case, &scratch, &cache, false);
    let (path, text) = case.fault;
    scratch.plant(path, text);
    let found = compare(&case, &scratch, &cache, true);
    assert!(found > 0, "{}: the planted fault was found", case.unit.name);
}

#[test]
fn ruff_finds_what_studios_lint_finds() {
    check(Case {
        tool: Tool::Ruff,
        folders: PY,
        links: PY_LINKS,
        unit: unit(
            "platform-api-ruff",
            Tool::Ruff,
            "apps/platform-api",
            &["."],
            &[".venv/bin/ruff"],
            "0.17.6",
        ),
        studio: &[".venv/bin/ruff", "check", "."],
        report: &[".venv/bin/ruff", "check", "--output-format", "json", "."],
        fault: ("apps/platform-api/app/fg_fault.py", "import os\n"),
    });
}

#[test]
fn mypy_finds_what_studios_typecheck_finds() {
    check(Case {
        tool: Tool::Mypy,
        folders: PY,
        links: PY_LINKS,
        unit: unit(
            "platform-api-mypy",
            Tool::Mypy,
            "apps/platform-api",
            &["app"],
            &[".venv/bin/mypy"],
            "2.4.1",
        ),
        studio: &[".venv/bin/mypy", "app"],
        report: &[".venv/bin/mypy", "-O", "json", "app"],
        fault: (
            "apps/platform-api/app/fg_fault.py",
            "count: int = \"one\"\n",
        ),
    });
}

#[test]
fn oxlint_finds_what_studios_lint_finds() {
    check(Case {
        tool: Tool::Oxlint,
        folders: JS,
        links: JS_LINKS,
        unit: unit(
            "web-admin-oxlint",
            Tool::Oxlint,
            "apps/web-admin",
            &["src"],
            OXLINT,
            "1.95.0",
        ),
        studio: &["bun", "--bun", "run", "lint"],
        report: &[
            "bun",
            "--bun",
            "node_modules/.bin/oxlint",
            "-f",
            "json",
            "src",
        ],
        fault: (
            "apps/web-admin/src/fg-fault.ts",
            "export const isMissing = (x: number) => x === NaN;\n",
        ),
    });
}

#[test]
fn oxfmt_finds_what_studios_lint_finds() {
    check(Case {
        tool: Tool::Oxfmt,
        folders: JS,
        links: JS_LINKS,
        unit: unit("web-admin-oxfmt", Tool::Oxfmt, "", &[GLOB], OXFMT, "0.80.0"),
        studio: &[
            "bun",
            "--bun",
            "run",
            "./scripts/node_modules/.bin/oxfmt",
            "--check",
            GLOB,
        ],
        report: &[
            "bun",
            "--bun",
            "run",
            "./scripts/node_modules/.bin/oxfmt",
            "--list-different",
            GLOB,
        ],
        fault: (
            "apps/web-admin/src/fg-fault.ts",
            "export const  spaced={a:1}\n",
        ),
    });
}

#[test]
fn tsc_finds_what_studios_typecheck_finds() {
    check(Case {
        tool: Tool::Tsc,
        folders: JS,
        links: JS_LINKS,
        unit: unit(
            "web-admin-tsc",
            Tool::Tsc,
            "apps/web-admin",
            &[],
            TSC,
            "7.0.2",
        ),
        studio: &["bun", "--bun", "run", "typecheck"],
        report: &[
            "bun",
            "--bun",
            "node_modules/.bin/tsc",
            "--noEmit",
            "--pretty",
            "false",
        ],
        fault: (
            "apps/web-admin/src/fg-fault.ts",
            "export const count: number = \"one\";\n",
        ),
    });
}
