//! Copy a Git stream through a bounded pipe. A consumer that goes away also ends its producer.

use super::Change;
use fastgate_base::{launch, pipe, started};
use fastgate_workspace::git::command;
use std::io::{self, Read, Write};
use std::process::Stdio;
use std::time::Instant;

/// With a path, Git drops a merged branch that changed nothing in the end, but a push hands out each
/// of its commits. So every query asks for the full history.
const HISTORY: &[&str] = &[
    "--full-history",
    "--topo-order",
    "--no-show-signature",
    "--no-notes",
    "--no-decorate",
];

const OPTIONS: &[&str] = &[
    "--no-ext-diff",
    "--no-textconv",
    "--no-color",
    "--no-relative",
];

/// Treat a rename as an addition. The old path could be closed, so never print a deletion.
pub(super) fn files<'a>(args: &[&'a str], format: &[&'a str]) -> Vec<&'a str> {
    let mut query = vec![args[0], "--no-renames", "--diff-filter=d"];
    if args[0] == "log" {
        query.push("--no-merges");
    }
    query.extend_from_slice(format);
    query.extend_from_slice(&args[1..]);
    query
}

pub(super) fn patch(
    change: &Change,
    args: &[&str],
    deadline: Instant,
    out: &mut impl Write,
) -> io::Result<()> {
    let patch = files(args, &["--unified=0", "--src-prefix=a/", "--dst-prefix=b/"]);
    read(change, &patch, &change.paths, deadline, |mut input| {
        io::copy(&mut input, out).map(|_| ())
    })
}

pub(super) fn read(
    change: &Change,
    args: &[&str],
    paths: &[String],
    deadline: Instant,
    consume: impl FnOnce(Input) -> io::Result<()>,
) -> io::Result<()> {
    let diff = args[0] == "diff";
    let repo = if diff { &change.diff } else { &change.repo };
    let (input, output) = launch::locked(pipe::pair)?;
    let mut git = command(&repo.top).map_err(|_| io::ErrorKind::Other)?;
    if let Some(index) = &repo.index {
        git.env("GIT_INDEX_FILE", index);
    }
    git.args(["--no-optional-locks", args[0]]).args(OPTIONS);
    if args[0] == "log" {
        git.args(HISTORY);
    }
    git.args(&args[1..])
        .arg("--")
        .args(paths)
        .stdin(Stdio::null())
        .stdout(output)
        .stderr(Stdio::null());
    let mut child = started::asking(|| launch::spawn(&mut git))?;
    drop(git);
    let copied = consume(Input { input, deadline });
    if copied.is_ok()
        && let Ok(Some(status)) = launch::wait_until(&mut child, deadline)
    {
        return match status.success() {
            true => Ok(()),
            false => Err(io::ErrorKind::Other.into()),
        };
    }
    let _ = child.kill();
    let _ = child.wait();
    copied.and(Err(io::ErrorKind::Other.into()))
}

pub(super) struct Input {
    input: pipe::Reader,
    deadline: Instant,
}

impl Read for Input {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() || fastgate_base::stop::asked() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.input.set_read_timeout(left)?;
        self.input.read(buffer)
    }
}
