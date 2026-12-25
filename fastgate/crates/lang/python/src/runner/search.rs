//! Finds the one earlier file that another needs to pass.

use crate::groups::parts;
use crate::process::{Bench, Job, Outcome, Ran, Watch};
use crate::records::FileRecord;
use std::collections::BTreeMap;

/// Whether the process proves that `file` passes after the files that ran before it there.
pub(super) fn cures(ran: &Ran, file: &str) -> bool {
    ran.outcome() == Outcome::Whole && ran.passes(file)
}

/// Waits for the first process that cures `file`, and ends the others then: they only search.
struct Search<'a> {
    file: &'a str,
    found: Option<usize>,
}

impl Watch for Search<'_> {
    fn ended(&mut self, place: usize, ran: &Ran) -> Option<Job> {
        if self.found.is_none() && cures(ran, self.file) {
            self.found = Some(place);
        }
        None
    }

    fn until(&mut self, _place: usize, _ran: &Ran) -> Option<Vec<String>> {
        self.found.map(|_| Vec::new())
    }
}

/// The one file that `file` passes after, of those `again` ran before it. The last one is the
/// likeliest, and alone with it nothing else takes what the file wants. Then come the others in its
/// folder, and then the rest.
pub(super) fn needed(
    bench: &Bench<'_>,
    width: u32,
    again: &Ran,
    file: &str,
) -> fastgate_diag::Result<Option<String>> {
    let Some((last, others)) = again.before(file).split_last() else {
        return Ok(None);
    };
    let folder = |name: &str| name.rsplit_once('/').map(|(folder, _)| folder.to_owned());
    let (near, far): (Vec<_>, Vec<_>) =
        others.iter().partition(|name| folder(name) == folder(file));
    for files in [vec![last], near, far] {
        if let Some(need) = one_of(bench, width, again, (&files, file))? {
            return Ok(Some(need));
        }
    }
    Ok(None)
}

/// The one of `files` that cures `file`. All of them run in even parts side by side, and the part
/// that cures it is cut again.
fn one_of(
    bench: &Bench<'_>,
    width: u32,
    again: &Ran,
    (files, file): (&[&String], &str),
) -> fastgate_diag::Result<Option<String>> {
    let cost = |name: &&String| {
        let ms = again.files.get(*name).copied().unwrap_or_default();
        let record = FileRecord {
            ms,
            ..FileRecord::default()
        };
        ((*name).clone(), record)
    };
    let mut left: BTreeMap<_, _> = files.iter().map(cost).collect();
    while !left.is_empty() {
        // Threads that went back with an earlier part may be in use by now.
        let mut cut = parts(&left, bench.ctx.hold(width));
        let with = |part: &Vec<String>| {
            let file = file.to_owned();
            Job {
                stops: true,
                ..Job::only(part.iter().cloned().chain([file]).collect())
            }
        };
        let jobs: Vec<_> = cut.iter().map(with).collect();
        let mut search = Search { file, found: None };
        bench.watch(&jobs, true, &mut |_| {}, &mut search)?;
        let Some(found) = search.found else {
            break;
        };
        let part = cut.swap_remove(found);
        if part.len() == 1 {
            return Ok(part.into_iter().next());
        }
        left.retain(|name, _| part.contains(name));
    }
    Ok(None)
}

#[cfg(test)]
mod tests;
