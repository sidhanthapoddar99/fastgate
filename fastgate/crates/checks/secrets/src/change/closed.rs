//! Ask for names before asking for content. Even an excluded credential file must stay out
//! of the patch, and a file that disappeared between two commits can still be in history.

use super::{Change, stream};
use crate::{Report, Secrets, Unknown, clean};
use fastgate_base::forbidden;
use std::collections::BTreeSet;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::time::Instant;

pub(super) fn inspect(
    change: &mut Change,
    rules: &Secrets,
    report: &mut Report,
    deadline: Instant,
) -> io::Result<()> {
    let mut tracked = BTreeSet::new();
    records(change, "--name-only", deadline, |path| {
        if forbidden(Path::new(path)) {
            tracked.insert(path.to_owned());
        }
        Ok(())
    })?;
    leave_out(change, rules, report, tracked)?;
    // Counting lines reads a file, so ask only after every credential path was excluded.
    records(change, "--numstat", deadline, |line| {
        if let Some(path) = line.strip_prefix("-\t-\t") {
            let name = relative(change, path)?;
            if !rules.excludes(name) {
                report.binary.push(clean(name.to_owned()));
            }
        }
        Ok(())
    })
}

fn records(
    change: &Change,
    format: &str,
    deadline: Instant,
    mut take: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<()> {
    let mut queries = change.range.diffs();
    if let Some(range) = &change.range.history {
        queries.push(vec!["log", "--format=", range]);
    }
    for query in queries {
        let args = stream::files(&query, &[format, "-z"]);
        stream::read(change, &args, &change.paths, deadline, |input| {
            let mut reader = BufReader::new(input);
            let mut bytes = Vec::new();
            while reader.read_until(0, &mut bytes)? != 0 {
                if bytes.pop() != Some(0) {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                if !bytes.is_empty() {
                    let text =
                        std::str::from_utf8(&bytes).map_err(|_| io::ErrorKind::InvalidData)?;
                    take(text)?;
                }
                bytes.clear();
            }
            Ok(())
        })?;
    }
    Ok(())
}

fn relative<'a>(change: &Change, path: &'a str) -> io::Result<&'a str> {
    path.strip_prefix(&change.repo.prefix)
        .ok_or(io::ErrorKind::InvalidData.into())
}

fn leave_out(
    change: &mut Change,
    rules: &Secrets,
    report: &mut Report,
    tracked: BTreeSet<String>,
) -> io::Result<()> {
    let mut closed = BTreeSet::new();
    for path in tracked {
        change.paths.push(format!(":(exclude,literal){path}"));
        let name = relative(change, &path)?;
        if !rules.excludes(name) {
            closed.insert(name.to_owned());
        }
    }
    let tracked = !closed.is_empty();
    change.new.retain(|name| {
        if !forbidden(Path::new(name)) {
            return true;
        }
        if !rules.excludes(name) {
            closed.insert(name.clone());
        }
        false
    });
    if !closed.is_empty() {
        report.closed = closed.into_iter().map(clean).collect();
        let mut unknown = reason(tracked);
        if let Some(earlier) = report.unknown.take() {
            unknown.why = format!("{} {}", earlier.why, unknown.why);
            unknown.way_out = format!("{} {}", earlier.way_out, unknown.way_out);
        }
        report.unknown = Some(unknown);
    }
    Ok(())
}

fn reason(tracked: bool) -> Unknown {
    let (why, way_out) = if tracked {
        (
            "Git tracks a credential file that fastgate never opens.",
            "Take it out of Git, and make new keys for what is in it.",
        )
    } else {
        (
            "A credential file is not ignored, so the next commit takes it along, \
             and fastgate never opens such a file.",
            "Add it to .gitignore.",
        )
    };
    Unknown {
        why: why.into(),
        way_out: way_out.into(),
    }
}
