//! What a `test` script says, when it only checks and then calls one test tool in plain words.

use super::Suite;
use super::tree::{Tree, resolve};
use crate::config::form::keys::boundary::TestTool;
use crate::config::keys::target::Runner;
use crate::config::suite_owns_flag;

/// A script in fastgate's words.
pub(super) struct Call<'s> {
    pub(super) runner: Runner,
    pub(super) suite: Suite,
    /// The checks before the tests.
    pub(super) checks: Vec<&'s str>,
}

/// `None` for any other script: a step before the tests may make what they read, and a word that is
/// not understood may choose other tests.
pub(super) fn call<'s>(tree: &Tree<'_>, at: &str, script: &'s str) -> Option<Call<'s>> {
    let plain = |c: char| c.is_ascii_alphanumeric() || " -_./=:,@".contains(c);
    let mut checks: Vec<&str> = script.split("&&").map(str::trim).collect();
    let last = checks.pop()?;
    if !script.replace("&&", "").chars().all(plain) || !checks.iter().all(|step| is_check(step)) {
        return None;
    }
    let words: Vec<&str> = last.split_whitespace().collect();
    let (runner, tool, words) = match words[..] {
        ["vitest", "run", ..] => (Runner::Vitest, TestTool::Vitest, &words[2..]),
        ["vitest", ..] => (Runner::Vitest, TestTool::Vitest, &words[1..]),
        ["jest", ..] => (Runner::Jest, TestTool::Jest, &words[1..]),
        ["bun", "test", ..] => (Runner::Bun, TestTool::Bun, &words[2..]),
        _ => return None,
    };
    let mut suite = Suite {
        tool: Some(tool),
        ..Suite::default()
    };
    let mut before = "";
    for &word in words {
        let file = resolve(at, word).filter(|path| tree.under(path).next().is_some());
        match (word, file) {
            _ if word.starts_with('-') => {
                (!suite_owns_flag(runner, word)).then(|| suite.flags.push(word.to_owned()))?;
            }
            _ if ["-c", "--config"].contains(&before) => suite.flags.push(word.to_owned()),
            // After another flag, a word may be its value or a folder of tests.
            (_, Some(file)) if !before.starts_with('-') || before.contains('=') => {
                suite.files.push(file);
            }
            _ => return None,
        }
        before = word;
    }
    // The folder of the package itself is all of its tests.
    suite.files.retain(|file| file != at);
    Some(Call {
        runner,
        suite,
        checks,
    })
}

/// A lint, format or type check that leaves nothing behind for the tests.
fn is_check(step: &str) -> bool {
    let mut words = step.split(' ');
    match words.next() {
        Some("eslint" | "oxlint" | "biome" | "prettier") => true,
        // Without the flag it builds.
        Some("tsc") => words.any(|word| word == "--noEmit"),
        _ => false,
    }
}
