//! A run over many files: each test file's findings from the cache when its content, the rules
//! and its policy are unchanged, the rest checked side by side.

use crate::check::check_file;
use crate::lang::Lang;
use crate::policy::{Policy, Settings};
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_findings::{Cache, Digest, Finding, KeyBuilder, UnitResult, pool};
use std::path::Path;
use std::time::Instant;

/// Changes whenever a rule counts differently, so no cached finding outlives its rule.
pub const RULES_VERSION: &str = "5";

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
    /// `None` checks every file, as with `--no-cache`.
    pub cache: Option<&'a Cache>,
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
    cached: bool,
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
                if c.cached {
                    result.cached += 1;
                } else {
                    result.checked += 1;
                }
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
    // A key that cannot be built is an error, never an empty key every file would share.
    let key = match key(path, &bytes, &policy) {
        Ok(k) => k,
        Err(why) => return unread(path, format!("{path}: {why}")),
    };
    if let Some(findings) = ctx.cache.and_then(|c| c.get(&key)) {
        return Outcome::Findings(Checked {
            findings,
            cached: true,
            problem: None,
        });
    }
    checked(path, lang, text, &policy, ctx.cache.map(|c| (c, &key)))
}

/// The longest test file read; a longer one is not test code a person wrote.
const MAX_FILE: usize = 16 * 1024 * 1024;

fn checked(
    path: &str,
    lang: Lang,
    text: &str,
    policy: &Policy,
    keep: Option<(&Cache, &Digest)>,
) -> Outcome {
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
    if let Some((cache, key)) = keep.filter(|_| problem.is_none()) {
        // A failed write is only a miss next time.
        let _ = cache.put(key, &c.findings);
    }
    Outcome::Findings(Checked {
        findings: c.findings,
        cached: false,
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

/// The file's key, or why there is none, in which case the file is checked and nothing kept.
fn key(path: &str, content: &[u8], policy: &Policy) -> Result<Digest, String> {
    let policy = serde_json::to_string(policy)
        .map_err(|e| format!("its policy could not be written for a key: {e}"))?;
    Ok(KeyBuilder::default()
        .part("checker", TOOL.as_bytes())
        .part("version", env!("CARGO_PKG_VERSION").as_bytes())
        .part("rules", RULES_VERSION.as_bytes())
        .part("policy", policy.as_bytes())
        .part("path", path.as_bytes())
        .part("content", content)
        .finish())
}
