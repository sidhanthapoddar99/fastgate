//! Which units ended green in this checkout and which did not, for the next selection by the changed
//! files.

use super::reuse::Scoped;
use crate::commands::native_check::pick::Pick;
use fastgate_cache::ordinary::not_green::{self, End};
use fastgate_diag::findings::UnitResult;
use fastgate_exec::process::owned;
use fastgate_lint::Scope;
use fastgate_workspace::config::Loaded;
use std::borrow::Cow;
use std::collections::BTreeSet;

/// Keeps how each of `units`, which `pick` holds, ended: whether it is green, and over which files. A
/// unit that the user stopped says nothing.
pub(super) fn keep<'u>(
    (loaded, pick): (&Loaded, &Pick),
    scope: Scoped<'_>,
    units: impl Iterator<Item = (&'u UnitResult, bool)>,
) {
    let jobs = pick.jobs(loaded);
    let ends = units.filter_map(|(unit, green)| {
        let job = jobs.iter().find(|job| job.unit.name == unit.name())?;
        let over = match job.scope {
            Scope::Full => None,
            Scope::Changed(files) => Some(files),
        };
        let check = &job.unit.name;
        if green {
            return Some(End::green(check, over.map(Cow::Borrowed)));
        }
        (!owned::stopping()).then(|| End {
            check,
            over: over.map(Cow::Borrowed),
            left: over.map(|files| blamed(unit, files)),
        })
    });
    let ends: Vec<_> = ends.collect();
    not_green::keep((scope.home, scope.project), &loaded.root, &ends);
}

/// Those of `files` that `unit` found something in. A tool that broke off names none, and then any of
/// them can be why.
fn blamed<'f>(unit: &UnitResult, files: &'f BTreeSet<String>) -> Cow<'f, BTreeSet<String>> {
    let named = unit
        .findings()
        .iter()
        .filter_map(|found| found.file.as_ref());
    let named: BTreeSet<_> = named
        .filter(|file| files.contains(*file))
        .cloned()
        .collect();
    match named.is_empty() {
        true => Cow::Borrowed(files),
        false => Cow::Owned(named),
    }
}
