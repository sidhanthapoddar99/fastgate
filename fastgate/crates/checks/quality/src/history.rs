//! One newest-first walk. Names point directly to the files on disk today.
//! Even after the requested end, a rename tells us where to put older edits.

use crate::files::{Files, Kind};
use crate::pairs::Pairs;
use crate::{Code, Period, invalid, scope, weeks};
use fastgate_diag::{Diagnostic, Result};
use fastgate_workspace::git::Repo;
use std::cmp::Reverse;

pub(super) fn log(repo: &Repo, head: &str, period: Period) -> Result<Vec<u8>> {
    let threads = fastgate_base::threads::own_or_one().min(8);
    in_parts(repo, head, period, threads, 100)
}

/// Select and order once. Each process diffs only the commits it is given,
/// without walking back through other parts of the history.
pub(super) fn in_parts(
    repo: &Repo,
    head: &str,
    period: Period,
    threads: usize,
    minimum: usize,
) -> Result<Vec<u8>> {
    let shallow = repo.is_shallow()?;
    let folder = (!repo.prefix.is_empty()).then(|| scope(repo));
    let path = folder.as_deref();
    let paths = path.as_slice();
    let commits = select(repo, head, period, shallow, paths)?;
    if commits.is_empty() {
        return Ok(commits);
    }
    // Every full object name has the same width as HEAD and ends with LF.
    let width = head.len() + 1;
    if !commits.len().is_multiple_of(width) {
        return Err(invalid("git rev-list"));
    }
    let count = commits.len() / width;
    let parts = (count / minimum).clamp(1, threads);
    let split = |i: usize| (count * i / parts) * width;
    let groups: Vec<_> = (0..parts)
        .map(|i| &commits[split(i)..split(i + 1)])
        .collect();
    let args = options(shallow, paths);
    let results = fastgate_base::parallel::ordered(&groups, parts, |ids| {
        repo.read_input(&args, ids)
    });
    join(results)
}

fn join(results: Vec<Option<Result<Vec<u8>>>>) -> Result<Vec<u8>> {
    let mut replies = results
        .into_iter()
        .map(|part| part.ok_or_else(|| invalid("git log"))?)
        .collect::<Result<Vec<_>>>()?
        .into_iter();
    let mut joined = replies.next().ok_or_else(|| invalid("git log"))?;
    joined.reserve_exact(replies.as_slice().iter().map(Vec::len).sum());
    for bytes in replies {
        joined.extend_from_slice(&bytes);
    }
    Ok(joined)
}

fn select(
    repo: &Repo,
    head: &str,
    period: Period,
    shallow: bool,
    paths: &[&str],
) -> Result<Vec<u8>> {
    let since = format!("--since-as-filter=@{} +0000", period.since_ms.max(0) / 1000);
    let mut args = vec![
        "--no-optional-locks",
        "rev-list",
        "--no-abbrev-commit",
        &since,
        "--full-history",
        "--topo-order",
        "--no-merges",
    ];
    if shallow {
        args.push("--sparse");
    }
    args.extend([head, "--"]);
    args.extend_from_slice(paths);
    repo.read(&args)
}

fn options<'a>(shallow: bool, paths: &[&'a str]) -> Vec<&'a str> {
    let root = if shallow {
        "log.showRoot=false"
    } else {
        "log.showRoot=true"
    };
    let mut args = vec![
        "--no-optional-locks",
        "-c",
        root,
        "log",
        "--no-walk=unsorted",
        "--stdin",
        "--full-history",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-relative",
        "--no-show-signature",
        "--no-notes",
        "--no-decorate",
        "--find-renames",
        "--raw",
        "--no-abbrev",
        "--numstat",
        "-z",
    ];
    // A shallow root has no parent to diff. Keep its date, even if it holds no project files.
    if shallow {
        args.extend(["--sparse", "--format=tformat:@%ct %P"]);
    } else {
        args.push("--format=tformat:@%ct");
    }
    args.push("--");
    args.extend_from_slice(paths);
    args
}

pub(super) fn count(mut files: Files, log: &[u8], prefix: &str, period: Period) -> Result<Code> {
    let mut pairs = Pairs::new(files.report.places.len());
    let mut commit = Commit::default();
    let mut count = 0;
    let mut fields = log
        .split_inclusive(|&b| b == 0)
        .map(|s| s.strip_suffix(&[0]));
    while let Some(field) = fields.next() {
        let field = field.ok_or_else(bad)?;
        let row = field.strip_prefix(b"\n").unwrap_or(field);
        if let Some(header) = row.strip_prefix(b"@") {
            commit.finish(&mut files.report, &mut pairs);
            commit.week = start(header, period, &mut files.report)?;
            if let Some(week) = commit.week {
                count = count.max(week + 1);
            }
        } else if row.starts_with(b":") {
            raw(row, &mut fields, &mut files, prefix.as_bytes())?;
        } else {
            commit.row(row, &mut fields, &mut files)?;
        }
    }
    commit.finish(&mut files.report, &mut pairs);
    let mut report = files.report;
    report.pairs = pairs.finish(&report.places);
    report.unread.sort_unstable();
    report.unread.dedup();
    report.places.retain(|p| p.changes != 0);
    period.finish(&mut report, count);
    report.places.sort_unstable_by(|a, b| {
        let rank = |p: &crate::Place| Reverse(u128::from(p.lines) * p.changes as u128);
        rank(a).cmp(&rank(b)).then_with(|| a.path.cmp(&b.path))
    });
    Ok(report)
}

fn start(header: &[u8], period: Period, report: &mut Code) -> Result<Option<usize>> {
    let header = std::str::from_utf8(header).map_err(|_| bad())?;
    let mut fields = header.split(' ');
    let when = fields
        .next()
        .ok_or_else(bad)?
        .parse::<i64>()
        .map_err(|_| bad())?;
    let ms = when.checked_mul(1000).ok_or_else(bad)?;
    if fields.next() == Some("") && period.since_ms < ms {
        report.history_since_ms = Some(report.history_since_ms.map_or(ms, |old| old.min(ms)));
    }
    Ok(period.week(ms))
}

fn path<'a>(fields: &mut impl Iterator<Item = Option<&'a [u8]>>) -> Result<&'a [u8]> {
    fields
        .next()
        .flatten()
        .filter(|p| !p.is_empty())
        .ok_or_else(bad)
}

/// Only the raw status distinguishes deletion from an edit that empties a file.
fn raw<'a>(
    row: &[u8],
    fields: &mut impl Iterator<Item = Option<&'a [u8]>>,
    files: &mut Files,
    prefix: &[u8],
) -> Result<()> {
    let status = row.rsplit(|&b| b == b' ').next().ok_or_else(bad)?;
    let name = path(fields)?;
    match status.first() {
        Some(b'D') => files.deleted(name, name.strip_prefix(prefix).ok_or_else(bad)?),
        Some(b'R') => {
            path(fields)?;
        }
        Some(b'A' | b'M' | b'T') => {}
        _ => return Err(bad()),
    }
    Ok(())
}

/// A rename has an empty third column and two separate NUL-terminated names.
/// Replace any newer use of the old name, even when the destination is excluded.
fn follow<'a>(
    name: &[u8],
    fields: &mut impl Iterator<Item = Option<&'a [u8]>>,
    files: &mut Files,
) -> Result<Option<Kind>> {
    if !name.is_empty() {
        return Ok(files.names.get(name).copied());
    }
    let old = path(fields)?;
    let new = path(fields)?;
    let kind = files.names.remove(new);
    if let Some(kind) = kind {
        files.names.insert(old.to_owned(), kind);
    } else {
        files.names.remove(old);
    }
    Ok(kind)
}

#[derive(Default)]
struct Commit {
    week: Option<usize>,
    changed: bool,
    paths: Vec<usize>,
    deleted: usize,
}

impl Commit {
    fn row<'a>(
        &mut self,
        row: &[u8],
        fields: &mut impl Iterator<Item = Option<&'a [u8]>>,
        files: &mut Files,
    ) -> Result<()> {
        let mut columns = row.splitn(3, |&b| b == b'\t');
        let added = columns.next().ok_or_else(bad)?;
        let removed = columns.next().ok_or_else(bad)?;
        let name = columns.next().ok_or_else(bad)?;
        let kind = follow(name, fields, files)?;
        let (Some(kind), Some(week)) = (kind, self.week) else {
            return Ok(());
        };
        let (added, removed) = match (added, removed) {
            (b"0", b"0") => return Ok(()),
            (b"-", b"-") => {
                files.binary(kind);
                (0, 0)
            }
            _ => (number(added)?, number(removed)?),
        };
        self.record(&mut files.report, kind, week, added, removed);
        Ok(())
    }

    fn record(&mut self, report: &mut Code, kind: Kind, week: usize, added: u64, removed: u64) {
        self.changed = true;
        let total = match kind {
            Kind::Test(_) | Kind::Deleted { test: true } => &mut report.tests,
            Kind::Deleted { test: false } => {
                self.deleted += 1;
                &mut report.code
            }
            Kind::Code(id) => {
                self.paths.push(id);
                let place = &mut report.places[id];
                place.changes += 1;
                weeks::record(&mut place.weeks, week, added, removed);
                &mut report.code
            }
        };
        weeks::record(&mut total.weeks, week, added, removed);
    }

    fn finish(&mut self, report: &mut Code, pairs: &mut Pairs) {
        if self.changed {
            report.commits += 1;
            pairs.commit(&mut self.paths, self.deleted, &report.places);
            self.changed = false;
            self.paths.clear();
            self.deleted = 0;
        }
    }
}

fn number(bytes: &[u8]) -> Result<u64> {
    std::str::from_utf8(bytes)
        .ok()
        .and_then(|text| text.parse().ok())
        .ok_or_else(bad)
}

fn bad() -> Box<Diagnostic> {
    invalid("git log")
}
