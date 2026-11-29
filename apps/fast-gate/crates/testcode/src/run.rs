//! Read and check each selected test file in path order.

use crate::check::check_file;
use crate::lang::Lang;
use crate::policy::{Policy, Settings};
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_findings::{Finding, UnitResult, pool};
use std::path::Path;
use std::time::Instant;

/// The checker's name in results and SARIF.
pub const TOOL: &str = "fast-gate";

/// The unit name every test-code run reports under.
pub const UNIT: &str = "test-code";

pub struct Ctx<'a> {
    /// The project root, absolute.
    pub root: &'a Path,
    /// The files to consider, relative to the root: every file of the project, or only the
    /// changed ones. Files that hold no tests are passed over.
    pub files: &'a [String],
    pub settings: &'a Settings,
    pub threads: usize,
}

/// What one file gave.
enum Outcome {
    /// Not a test file, or a Rust file with no test in it.
    Passed,
    /// The file's findings, and, when its syntax tree holds an error, the problem: the parts
    /// that parsed are still measured, but a test inside the broken part may be missed.
    Findings(Checked),
    Unread(Diagnostic),
}

/// One checked file, before it joins the result.
struct Checked {
    findings: Vec<Finding>,
    problem: Option<Diagnostic>,
}

/// Checks every test file among `ctx.files`, in path order whatever the threads.
pub fn check(ctx: &Ctx<'_>) -> UnitResult {
    let start = Instant::now();
    let mut candidates: Vec<(&str, Lang)> = ctx
        .files
        .iter()
        .filter_map(|f| {
            Lang::of(f)
                .filter(|l| l.is_test_code(f))
                .map(|l| (f.as_str(), l))
        })
        .collect();
    candidates.sort_unstable_by_key(|(path, _)| *path);
    let outcomes = pool::each(&candidates, ctx.threads, |(path, lang)| {
        one(path, *lang, ctx)
    });
    let mut result = UnitResult::new(UNIT, TOOL);
    result.version = Some(env!("CARGO_PKG_VERSION").to_owned());
    for outcome in outcomes {
        match outcome {
            Outcome::Passed => {}
            Outcome::Findings(mut c) => {
                result.problems.extend(c.problem);
                result.files += 1;
                result.checked += 1;
                result.findings.append(&mut c.findings);
            }
            Outcome::Unread(d) => result.problems.push(d),
        }
    }
    result.millis = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    // Every file was read or reported as unread, and an unread file is an error that stops the unit.
    result.complete().judged()
}

fn one(path: &str, lang: Lang, ctx: &Ctx<'_>) -> Outcome {
    let policy = ctx.settings.for_path(path);
    match fast_gate_findings::input::regular(ctx.root, Path::new(path)) {
        Ok(false) => return Outcome::Passed, // A confirmed deletion is not a current input.
        Ok(true) => {}
        Err(e) => {
            return unread(
                path,
                format!("`{path}` is not a readable project file: {e}"),
            );
        }
    }

    let bytes = match fast_gate_home::regular::read(&ctx.root.join(path), MAX_FILE) {
        Ok(Some(b)) => b,
        Ok(None) => return unread(path, format!("{path} is gone")),
        Err(e) => return unread(path, format!("{path} could not be read: {e:?}")),
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return unread(path, format!("{path} is not UTF-8 text"));
    };
    // Outside a test folder, Rust test code sits under a test attribute, which names `test`.
    if lang == Lang::Rust && !lang.whole_file_is_tests(path) && !text.contains("test") {
        return Outcome::Passed;
    }
    checked(path, lang, text, &policy)
}

/// The longest test file read; a longer one is not test code a person wrote.
const MAX_FILE: usize = 16 * 1024 * 1024;

fn checked(path: &str, lang: Lang, text: &str, policy: &Policy) -> Outcome {
    let c = match check_file(path, lang, text, policy) {
        Err(why) => return unread(path, why),
        Ok(c) => c,
    };
    if c.tests.is_empty() && c.findings.is_empty() && c.broken.is_none() && lang == Lang::Rust {
        return Outcome::Passed;
    }
    let problem = c.broken.map(|(line, column)| {
        let cause = format!(
            "{path}:{line}:{column}: the {} grammar reads a syntax error here, so a test inside it may be missed",
            lang.name()
        );
        problem(path, policy, cause)
    });
    Outcome::Findings(Checked {
        findings: c.findings,
        problem,
    })
}

/// A file that could not be read at all is an error whatever its rules, because nothing about it is
/// known.
fn unread(path: &str, cause: String) -> Outcome {
    let d = Diagnostic::error(&code::TEST_FILE_UNREAD, cause);
    Outcome::Unread(d.at(fast_gate_diag::Location::file(path)))
}

/// A file read in part: an error when a rule that applies to it fails, because what it would have
/// found is unknown, and a warning otherwise.
fn problem(path: &str, policy: &Policy, cause: String) -> Diagnostic {
    let d = if policy.any_fail() {
        Diagnostic::error(&code::TEST_FILE_UNREAD, cause)
    } else {
        Diagnostic::warning(&code::TEST_FILE_UNREAD, cause)
    };
    d.at(fast_gate_diag::Location::file(path))
}
