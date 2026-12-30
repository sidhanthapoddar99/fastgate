//! One newest-first walk. Names point directly to the files on disk today.
//! Even after the requested end, a rename tells us where to put older edits.

use crate::files::{Files, Kind};
use crate::pairs::Pairs;
use crate::{Code, Period, invalid, scope, weeks};
use fastgate_diag::{Diagnostic, Result};
use fastgate_workspace::git::Repo;
use std::cmp::Reverse;

pub(super) fn log(repo: &Repo, head: &str, period: Period) -> Result<Vec<u8>> {
    let shallow = repo.is_shallow()?;
    let since = format!("--since-as-filter=@{} +0000", period.since_ms.max(0) / 1000);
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
        &since,
        "--full-history",
        "--topo-order",
        "--no-merges",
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
    args.extend([head, "--"]);
    let folder = scope(repo);
    if !repo.prefix.is_empty() {
        args.push(&folder);
    }
    repo.read(&args)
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
