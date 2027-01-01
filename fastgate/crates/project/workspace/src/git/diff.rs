//! Reads changed paths with their Git modes and checks that the index exposes changes.

use crate::git::run::{fail, path_string};
use fastgate_diag::{Diagnostic, Result, codes::git};
use std::collections::BTreeSet;

impl crate::git::Repo {
    /// Index entries with their modes, object IDs, stages and visibility flags.
    /// Git's stat cache may be refreshed without changing any of these fields. A listing holds
    /// them, and one that this process kept is still right while the index is the file it was
    /// read from.
    pub fn index_entries(&self) -> Result<Vec<u8>> {
        Ok(self.listing()?.tracked.clone())
    }

    /// The links that Git tracks, relative to the top level.
    pub fn tracked_links(&self) -> Result<Vec<String>> {
        tracked_links(&self.listing()?.tracked)
    }
}

pub(super) struct Change {
    pub path: String,
    pub symlink: bool,
    /// True when the entry stayed at the same path and file mode (`M`), with only its bytes edited.
    pub content_only: bool,
}

fn records<'a>(bytes: &'a [u8], command: &str) -> Result<impl Iterator<Item = &'a [u8]> + use<'a>> {
    if !bytes.is_empty() && !bytes.ends_with(b"\0") {
        return Err(malformed(command));
    }
    Ok(bytes
        .split_inclusive(|&byte| byte == 0)
        .map(|record| &record[..record.len() - 1]))
}

fn malformed(command: &str) -> Box<Diagnostic> {
    fail(
        &git::GIT_FAILED,
        format!("`{command}` returned an invalid record"),
    )
}

/// `--raw -z --no-renames` yields a header and one path per change.
pub(super) fn parse(bytes: &[u8]) -> Result<Vec<Change>> {
    let command = "git diff --raw -z";
    let mut records = records(bytes, command)?;
    let mut out = Vec::new();
    while let Some(header) = records.next() {
        let mut fields = header.splitn(5, |&byte| byte == b' ');
        let [Some(old), Some(new), Some(_), Some(_), Some(status)] =
            std::array::from_fn(|_| fields.next())
        else {
            return Err(malformed(command));
        };
        if old.len() != 7
            || old[0] != b':'
            || new.len() != 6
            || !matches!(
                status.first(),
                Some(b'A' | b'D' | b'M' | b'T' | b'X' | b'B')
            )
        {
            return Err(malformed(command));
        }
        let path = records
            .next()
            .filter(|path| !path.is_empty())
            .ok_or_else(|| malformed(command))?;
        out.push(Change {
            path: path_string(path)?,
            symlink: old == b":120000" || new == b"120000",
            content_only: status == b"M" && old.get(1..) == Some(new),
        });
    }
    Ok(out)
}

/// The first index entry whose flag can hide a working-tree edit from Git's diff: skip-worktree,
/// as a sparse checkout sets outside its cone, or assume-unchanged. A changed-only run cannot
/// narrow by Git's list then, so it warns and selects every automatic target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hidden {
    /// The entry's path, relative to the Git top level.
    pub path: String,
    flags: &'static [&'static str],
}

impl Hidden {
    fn of(tag: u8, path: String) -> Self {
        let flags = match tag {
            b's' => &["skip-worktree", "assume-unchanged"][..],
            b'S' => &["skip-worktree"],
            _ => &["assume-unchanged"],
        };
        Self { path, flags }
    }

    /// The entry, its flags and what they can hide.
    pub fn describe(&self) -> String {
        format!(
            "`{}` is marked {}, so Git's diff can hide an edit to it",
            self.path,
            self.flags.join(" and ")
        )
    }

    /// The warning of a changed-only run, with the command that clears the flags.
    pub fn warning(&self) -> Diagnostic {
        let quoted = format!("'{}'", self.path.replace('\'', r"'\''"));
        let command = self
            .flags
            .iter()
            .map(|flag| format!("git update-index --no-{flag} -- {quoted}"))
            .collect::<Vec<_>>()
            .join(" && ");
        let cause = format!(
            "{}, and every automatic target is selected",
            self.describe()
        );
        Diagnostic::warning(&git::HIDDEN_PATH, cause)
            .about(&self.path)
            .note("Run the following command from the Git work tree root.")
            .next(command)
    }
}

/// The command whose records the two checks below read.
const LISTED: &str = "git ls-files -z -v -s";

/// The tag and path of one record of [`LISTED`]: `<tag> <mode> <blob> <stage>\t<path>`.
fn entry(record: &[u8]) -> Result<(u8, &[u8])> {
    let [tag, b' ', ..] = record else {
        return Err(malformed(LISTED));
    };
    let tab = record.iter().position(|&byte| byte == b'\t');
    let path = tab.and_then(|at| record.get(at + 1..));
    match path {
        Some(path) if !path.is_empty() && tag.is_ascii_alphabetic() => Ok((*tag, path)),
        _ => Err(malformed(LISTED)),
    }
}

/// `ls-files -v` marks each nonzero stage M, each skip-worktree entry S and assume-unchanged
/// entries with lowercase tags. Unmerged entries are an error; the first entry whose flag can hide
/// an edit is returned.
pub(super) fn require_complete_index(bytes: &[u8]) -> Result<Option<Hidden>> {
    let mut conflicts = BTreeSet::new();
    let mut masked = None;
    for record in records(bytes, LISTED)? {
        let (tag, path) = entry(record)?;
        match tag {
            b'M' | b'm' => {
                conflicts.insert(path);
            }
            _ if tag == b'S' || tag.is_ascii_lowercase() => {
                masked.get_or_insert((tag, path));
            }
            _ => {}
        }
    }
    if !conflicts.is_empty() {
        return Err(unmerged(conflicts));
    }
    masked
        .map(|(tag, path)| Ok(Hidden::of(tag, path_string(path)?)))
        .transpose()
}

/// File names in an index which has already passed the complete-index check.
pub(super) fn tracked_paths(bytes: &[u8]) -> Result<Vec<String>> {
    records(bytes, LISTED)?
        .map(|record| entry(record).and_then(|(_, path)| path_string(path)))
        .collect()
}

/// The links among those files.
pub(super) fn tracked_links(bytes: &[u8]) -> Result<Vec<String>> {
    let links = records(bytes, LISTED)?.filter(|record| record.get(2..8) == Some(b"120000"));
    links
        .map(|record| entry(record).and_then(|(_, path)| path_string(path)))
        .collect()
}

fn unmerged(paths: BTreeSet<&[u8]>) -> Box<Diagnostic> {
    let names = paths
        .into_iter()
        .map(|path| match std::str::from_utf8(path) {
            Ok(path) => format!("{path:?}"),
            Err(_) => format!("\"{}\"", path.escape_ascii()),
        })
        .collect::<Vec<_>>();
    fail(
        &git::UNMERGED_PATHS,
        format!(
            "resolve the merge or rebase conflicts before a changed-only run: {}",
            names.join(", ")
        ),
    )
}
