//! A run over many files: each test file's findings from the cache when its content, the rules
//! and its policy are unchanged, the rest checked side by side.

use crate::check::check_file;
use crate::lang::Lang;
use crate::policy::{Policy, Settings};
use fast_gate_diag::{Diagnostic, codes::lint as code};
use fast_gate_lint::cache::KeyBuilder;
use fast_gate_lint::{Cache, Finding, UnitResult};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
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
    Findings {
        findings: Vec<Finding>,
        cached: bool,
        problem: Option<Diagnostic>,
    },
    Unread(Diagnostic),
}

/// Checks every test file among `ctx.files`.
pub fn check(ctx: &Ctx<'_>) -> UnitResult {
    let start = Instant::now();
    let candidates: Vec<(&str, Lang)> = ctx
        .files
        .iter()
        .filter_map(|f| {
            Lang::of(f)
                .filter(|l| l.may_hold_tests(f))
                .map(|l| (f.as_str(), l))
        })
        .collect();
    let outcomes = side_by_side(&candidates, ctx);
    let mut result = UnitResult::new(UNIT, TOOL);
    result.version = Some(env!("CARGO_PKG_VERSION").to_owned());
    for outcome in outcomes {
        match outcome {
            Outcome::Passed => {}
            Outcome::Findings {
                mut findings,
                cached,
                problem,
            } => {
                result.problems.extend(problem);
                result.files += 1;
                if cached {
                    result.cached += 1;
                } else {
                    result.checked += 1;
                }
                result.findings.append(&mut findings);
            }
            Outcome::Unread(d) => result.problems.push(d),
        }
    }
    result.millis = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    result.judged()
}

fn side_by_side(candidates: &[(&str, Lang)], ctx: &Ctx<'_>) -> Vec<Outcome> {
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<Outcome>> = Mutex::new(Vec::with_capacity(candidates.len()));
    std::thread::scope(|s| {
        for _ in 0..ctx.threads.clamp(1, candidates.len().max(1)) {
            s.spawn(|| {
                while let Some((path, lang)) = candidates.get(next.fetch_add(1, Ordering::Relaxed))
                {
                    let o = one(path, *lang, ctx);
                    out.lock().unwrap_or_else(|p| p.into_inner()).push(o);
                }
            });
        }
    });
    out.into_inner().unwrap_or_else(|p| p.into_inner())
}

fn one(path: &str, lang: Lang, ctx: &Ctx<'_>) -> Outcome {
    let policy = ctx.settings.for_path(path);
    let bytes = match std::fs::read(ctx.root.join(path)) {
        Ok(b) => b,
        Err(e) => return unread(path, &policy, format!("{path} could not be read: {e}")),
    };
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return unread(path, &policy, format!("{path} is not UTF-8 text"));
    };
    // Outside a test folder, Rust test code sits under a test attribute, which names `test`.
    if lang == Lang::Rust && !lang.whole_file_is_tests(path) && !text.contains("test") {
        return Outcome::Passed;
    }
    let key = key(path, &bytes, &policy);
    if let Some(findings) = ctx.cache.and_then(|c| c.get(&key)) {
        return Outcome::Findings {
            findings,
            cached: true,
            problem: None,
        };
    }
    match check_file(path, lang, text, &policy) {
        Err(why) => unread(path, &policy, why),
        Ok(c)
            if c.tests.is_empty()
                && c.findings.is_empty()
                && c.broken.is_none()
                && lang == Lang::Rust =>
        {
            Outcome::Passed
        }
        Ok(c) => {
            let problem = c.broken.map(|(line, column)| {
                let cause = format!(
                    "{path}:{line}:{column}: the {} grammar reads a syntax error here, so a test inside it may be missed",
                    lang.name()
                );
                problem(path, &policy, cause)
            });
            if let Some(cache) = ctx.cache.filter(|_| problem.is_none()) {
                // A failed write is only a miss next time.
                let _ = cache.put(&key, &c.findings);
            }
            Outcome::Findings {
                findings: c.findings,
                cached: false,
                problem,
            }
        }
    }
}

fn unread(path: &str, policy: &Policy, cause: String) -> Outcome {
    Outcome::Unread(problem(path, policy, cause))
}

/// A file read in part or not at all: an error when a rule that applies to it fails, because
/// what it would have found is unknown, and a warning otherwise.
fn problem(path: &str, policy: &Policy, cause: String) -> Diagnostic {
    let d = if policy.any_fail() {
        Diagnostic::error(&code::TEST_FILE_UNREAD, cause)
    } else {
        Diagnostic::warning(&code::TEST_FILE_UNREAD, cause)
    };
    d.at(fast_gate_diag::Location::file(path))
}

fn key(path: &str, content: &[u8], policy: &Policy) -> String {
    KeyBuilder::default()
        .part("checker", TOOL.as_bytes())
        .part("version", env!("CARGO_PKG_VERSION").as_bytes())
        .part("rules", RULES_VERSION.as_bytes())
        .part(
            "policy",
            serde_json::to_string(policy).unwrap_or_default().as_bytes(),
        )
        .part("path", path.as_bytes())
        .part("content", content)
        .finish()
}
