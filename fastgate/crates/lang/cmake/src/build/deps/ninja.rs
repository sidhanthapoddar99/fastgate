//! The files that Ninja's own list says the compilers read.

use super::Run;
use crate::changes::{Moment, moment, since};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// Past this many bytes of output names, Ninja is asked for its whole list, because a command line
/// holds only so much.
const MOST_NAMED: usize = 128 << 10;

/// Gives `add` each file that Ninja's list in `dir` names for the outputs `made`, or for every
/// output it knows when `made` is `None`. Ninja prints each path indented. A list for `made` that
/// Ninja cannot give is asked for whole.
pub(super) fn listed(
    ninja: &str,
    dir: &Path,
    made: Option<&[String]>,
    run: Run<'_>,
    add: &mut dyn FnMut(&str),
) -> Result<(), String> {
    let folder = dir.display().to_string();
    let mut ask = |targets: &[String]| {
        let mut argv = [ninja, "-C", &folder, "-t", "deps"]
            .map(str::to_owned)
            .to_vec();
        argv.extend_from_slice(targets);
        run(&argv, &mut |line| {
            if line.starts_with("    ") {
                add(line.trim());
            }
        })
    };
    match made {
        Some([]) => Ok(()),
        Some(made) if ask(made).is_ok() => Ok(()),
        _ => ask(&[]),
    }
}

/// The outputs that Ninja's log in `dir` names and that were written since `started`. `None` when
/// the log cannot be read whole or they are too many for one command line.
pub(super) fn made_since(dir: &Path, started: Moment) -> Option<Vec<String>> {
    let log = fs::read_to_string(dir.join(".ninja_log")).ok()?;
    let mut lines = log.lines();
    lines
        .next()
        .filter(|first| first.starts_with("# ninja log v"))?;
    // Each line is its start, end, the output's time, the output and the command's hash.
    let output = |line: &str| {
        let fields: Vec<&str> = line.split('\t').collect();
        (fields.len() == 5).then(|| fields[3].to_owned())
    };
    let outputs: Option<BTreeSet<String>> = lines.map(output).collect();
    let new = |name: &String| {
        let changed = fs::symlink_metadata(dir.join(name)).and_then(|meta| meta.modified());
        changed.is_ok_and(|time| since(moment(time), started))
    };
    let made: Vec<String> = outputs?.into_iter().filter(new).collect();
    (made.iter().map(String::len).sum::<usize>() <= MOST_NAMED).then_some(made)
}
