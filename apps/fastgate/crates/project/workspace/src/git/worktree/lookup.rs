//! Looks revisions up as commits, several in one `git cat-file --batch-check`, so a branch and a
//! commit reading of one name cost one Git process.

use crate::git::run::{fail, git_input};
use fastgate_diag::codes;
use std::path::Path;

/// What one revision names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Answer {
    /// A commit, by its full ID.
    Commit(String),
    /// Nothing, or nothing that peels to a commit.
    Missing,
    /// A short ID that several objects share.
    Ambiguous,
}

/// The longest revision asked about. A longer name names nothing here, and a bounded question
/// keeps Git's answer to the first line from filling its pipe before the second is written.
const LONGEST: usize = 4096;

/// The commit each revision names, read with Git's own revision rules from the repository that
/// holds `from`. A revision Git cannot take on one line of its input is [`Answer::Missing`]
/// without asking, and when no revision can be asked no Git process runs.
pub(super) fn commits(from: &Path, revisions: &[String]) -> fastgate_diag::Result<Vec<Answer>> {
    let asked: Vec<&String> = revisions.iter().filter(|r| askable(r)).collect();
    if asked.is_empty() {
        return Ok(vec![Answer::Missing; revisions.len()]);
    }
    let mut input = String::new();
    for revision in &asked {
        input.push_str(revision);
        input.push_str("^{commit}\n");
    }
    let args = ["cat-file", "--batch-check=%(objectname) %(objecttype)"];
    let ran = git_input(from, &args, &[128], input.as_bytes())?;
    if ran.code != Some(0) {
        return Err(super::outside_git(from, "look commits up", &ran));
    }
    let text = String::from_utf8(ran.stdout).map_err(|_| unexpected("an answer is not UTF-8"))?;
    let lines: Vec<&str> = text
        .strip_suffix('\n')
        .unwrap_or(&text)
        .split('\n')
        .collect();
    if lines.len() != asked.len() {
        return Err(unexpected("it answered a different number of questions"));
    }
    let mut lines = lines.into_iter();
    revisions
        .iter()
        .map(|revision| match askable(revision) {
            true => answer(revision, lines.next().unwrap_or_default()),
            false => Ok(Answer::Missing),
        })
        .collect()
}

/// A revision fits on one line of Git's input, and is not empty or overlong.
fn askable(revision: &str) -> bool {
    !revision.is_empty()
        && revision.len() <= LONGEST
        && !revision.bytes().any(|byte| byte.is_ascii_control())
}

/// One line of `%(objectname) %(objecttype)`, or Git's own word for a name it could not use.
fn answer(revision: &str, line: &str) -> fastgate_diag::Result<Answer> {
    if let Some((id, "commit")) = line.split_once(' ')
        && matches!(id.len(), 40 | 64)
        && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return Ok(Answer::Commit(id.to_owned()));
    }
    match line
        .strip_prefix(revision)
        .and_then(|rest| rest.strip_prefix("^{commit} "))
    {
        Some("missing") => Ok(Answer::Missing),
        Some("ambiguous") => Ok(Answer::Ambiguous),
        _ => Err(unexpected(&format!("`{line}` answers `{revision}`"))),
    }
}

/// Whether `name` can be a branch: Git's rules for a ref name, so that `refs/heads/<name>` holds
/// no revision syntax such as `~`, `^` or `@{` that would name another commit than the branch's.
pub(super) fn branch_name(name: &str) -> bool {
    const REFUSED: [char; 9] = [' ', '~', '^', ':', '?', '*', '[', '\\', '\u{7f}'];
    !name.is_empty()
        && !name.starts_with('-')
        && name != "@"
        && !name.ends_with('.')
        && !name.contains("..")
        && !name.contains("@{")
        && !name
            .chars()
            .any(|c| c.is_ascii_control() || REFUSED.contains(&c))
        && name
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

fn unexpected(why: &str) -> Box<fastgate_diag::Diagnostic> {
    fail(
        &codes::git::GIT_FAILED,
        format!("`git cat-file --batch-check` answered what fastgate cannot read: {why}"),
    )
}
