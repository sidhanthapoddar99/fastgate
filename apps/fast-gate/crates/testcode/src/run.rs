//! Read and check each selected test file in path order.

use crate::check::check_file;
use crate::lang::Lang;
use crate::policy::{Policy, Settings};
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_findings::input::{self, DirectoryIdentity, Identity};
use fast_gate_findings::result::{Evidence, Requirement};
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
    candidates.dedup();
    let files: Vec<_> = candidates
        .iter()
        .map(|(path, _)| (*path).to_owned())
        .collect();
    let identities = inventory(ctx.root, &files);
    let dirs = input::directories(ctx.root, &files);
    let work: Vec<_> = candidates.into_iter().zip(&identities).collect();
    let outcomes = pool::each(&work, ctx.threads, |((path, lang), stamp)| match stamp {
        Ok(Some(stamp)) => one(path, *lang, ctx, stamp),
        Ok(None) => Outcome::Passed,
        Err(e) => unread(
            path,
            format!("`{path}` is not a readable project file: {e}"),
        ),
    });
    let mut evidence = Evidence::new(&files, Requirement::Scan);
    for (path, outcome) in files.iter().cloned().zip(outcomes) {
        record(&mut evidence, path, outcome);
    }
    check_stability(ctx.root, &files, &identities, dirs, &mut evidence);
    let mut result = UnitResult::new(UNIT, TOOL);
    result.version = Some(env!("CARGO_PKG_VERSION").to_owned());
    result.millis = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    evidence.finish(result)
}

fn inventory(root: &Path, files: &[String]) -> Vec<std::io::Result<Option<Identity>>> {
    files
        .iter()
        .map(|path| input::identity(root, Path::new(path)))
        .collect()
}

type Directories = std::io::Result<std::collections::BTreeMap<String, Option<DirectoryIdentity>>>;

fn check_stability(
    root: &Path,
    files: &[String],
    previous: &[std::io::Result<Option<Identity>>],
    dirs: Directories,
    evidence: &mut Evidence,
) {
    for ((path, before), after) in files.iter().zip(previous).zip(inventory(root, files)) {
        if let Ok(before) = before
            && after.as_ref().ok() != Some(before)
        {
            evidence.problem(Diagnostic::error(
                &code::INPUT_CHANGED,
                format!("`{path}` changed while scanning test code"),
            ));
            return;
        }
    }
    let after = input::directories(root, files);
    if let Ok(before) = dirs
        && after.as_ref().ok() == Some(&before)
    {
        return;
    }
    evidence.problem(Diagnostic::error(
        &code::INPUT_CHANGED,
        "test input directories changed or could not be inspected",
    ));
}

fn record(evidence: &mut Evidence, path: String, outcome: Outcome) {
    let (checked, found) = match outcome {
        Outcome::Passed => (0, Vec::new()),
        Outcome::Findings(c) => {
            if let Some(problem) = c.problem {
                evidence.problem(problem);
            }
            (1, c.findings)
        }
        Outcome::Unread(problem) => {
            evidence.problem(problem);
            return;
        }
    };
    let files = [path];
    if let Err(why) = evidence.record(&files, &files[..checked], found) {
        evidence.problem(Diagnostic::error(&code::TOOL_OUTPUT, why));
    }
}

fn one(path: &str, lang: Lang, ctx: &Ctx<'_>, expected: &Identity) -> Outcome {
    let policy = ctx.settings.for_path(path);
    let bytes = match read(ctx.root, path, expected) {
        Ok(bytes) => bytes,
        Err(why) => return unread(path, why),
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

fn read(root: &Path, path: &str, expected: &Identity) -> Result<Vec<u8>, String> {
    use fast_gate_home::regular;
    let full = root.join(path);
    let why = || format!("`{path}` changed while being read");
    let mut file = regular::open(&full)
        .map_err(|e| format!("`{path}` could not be read: {e:?}"))?
        .ok_or_else(why)?;
    let stamp = |file: &std::fs::File| {
        file.metadata()
            .map(|m| Identity::from(&m))
            .map_err(|_| why())
    };
    if stamp(&file)? != *expected {
        return Err(why());
    }
    let bytes = regular::read_from(&mut file, MAX_FILE)
        .map_err(|e| format!("`{path}` could not be read: {e:?}"))?;
    if stamp(&file)? != *expected {
        return Err(why());
    }
    Ok(bytes)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_in_the_project_root_does_not_change_test_inputs() {
        let dir = tempfile::tempdir().expect("project");
        let root = dir.path();
        let files = ["test_a.py".to_owned()];
        std::fs::write(root.join(&files[0]), "def test_a(): pass\n").expect("test");
        let previous = inventory(root, &files);
        let dirs = input::directories(root, &files);
        std::fs::write(root.join("other-run.sarif"), "{}").expect("report");
        let mut evidence = Evidence::new(&files, Requirement::Scan);
        evidence
            .record(&files, &files, Vec::new())
            .expect("checked");
        check_stability(root, &files, &previous, dirs, &mut evidence);
        let result = evidence.finish(UnitResult::new(UNIT, TOOL));
        assert!(result.problems().is_empty(), "{:?}", result.problems());
    }
}
