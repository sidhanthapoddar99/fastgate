//! Whether what a Rust target says about the readers of its data files still fits the project.

use super::ChangedPath;
use super::catalog::Catalog;
use super::scope::{automatic_scope, data_readers};
use fastgate_diag::{
    Diagnostic, codes::select::DATA_READER_MISSING, codes::select::READS_TABLE_BAD,
};
use fastgate_reuse::table::{FILE, Section};
use fastgate_workspace::config::{DataReaders, Loaded, RunKind};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::Path;

/// One change in this many runs every package, so a reader that nobody named fails there.
const ONE_IN: u64 = 100;

/// The bytes of each changed file that the draw reads.
const DRAWN_BYTES: u64 = 1024 * 1024;

pub(super) const DRAWN: &str =
    "one change in a hundred does, to find a reader that `data-readers` does not name";

/// What `fastgate check` finds: an entry that names something that is not there, and a target
/// where the setting does nothing.
pub fn check(loaded: &Loaded, tracked: &[String]) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    let mut catalog = Catalog::new(&loaded.root, Vec::new(), false);
    for (name, run) in &loaded.config.runs {
        let Some(readers) = data_readers(run) else {
            continue;
        };
        found.extend(unmatched(readers, tracked, &[]));
        let Some((build, from)) = automatic_scope(&loaded.config, name, run) else {
            found.push(Diagnostic::warning(
                &DATA_READER_MISSING,
                format!(
                    "`target.{name}.data-readers` does nothing, because a run over a change runs \
                     every package of a target that sets `features`, `filter`, `only`, `except`, \
                     `needs` or the tests to build"
                ),
            ));
            continue;
        };
        match catalog.for_manifest(&build.manifest_declared, from, true).0 {
            Some(graph) => found.extend(graph.missing(readers)),
            None => found.push(Diagnostic::warning(
                &DATA_READER_MISSING,
                format!(
                    "the names in `target.{name}.data-readers` were not checked, because Cargo \
                     did not list the packages; a run over a change then runs every package"
                ),
            )),
        }
    }
    found
}

/// What `fastgate check` finds in the reads table's Rust section, over the workspace of every Rust
/// target: an error for each entry that names a package or a program no workspace holds, and a
/// warning for each package whose build may read a file no tool names and that has no entry of its
/// own.
pub fn check_table(loaded: &Loaded, section: &Section) -> Vec<Diagnostic> {
    // The full graph, which also names the path packages outside each workspace.
    let mut catalog = Catalog::new(&loaded.root, Vec::new(), true);
    let mut verdicts: Option<Vec<Option<String>>> = None;
    let mut promises = BTreeMap::new();
    for manifest in workspaces(loaded) {
        let Some(graph) = catalog.for_manifest(manifest, None, true).0 else {
            return vec![Diagnostic::warning(
                &READS_TABLE_BAD,
                format!(
                    "the programs in the `[rust]` section of `{FILE}` were not checked, because \
                     Cargo did not list the packages"
                ),
            )];
        };
        let next = graph.holds(section);
        // An entry is wrong only when no workspace holds what it names.
        verdicts = Some(match verdicts {
            None => next,
            Some(old) => old
                .into_iter()
                .zip(next)
                .map(|(old, new)| old.and(new))
                .collect(),
        });
        promises.extend(graph.promises());
    }
    let entries = section.entries().iter().zip(verdicts.unwrap_or_default());
    let wrong = entries.filter_map(|(entry, cause)| {
        let cause = format!("`{FILE}`: {}", cause?);
        Some(Diagnostic::error(&READS_TABLE_BAD, cause).at(entry.source.clone()))
    });
    wrong.chain(unpromised(section, &promises)).collect()
}

/// The manifest of each Rust target's workspace.
fn workspaces(loaded: &Loaded) -> BTreeSet<&Path> {
    let runs = loaded.config.runs.values();
    runs.filter_map(|run| match &run.kind {
        RunKind::Rust(rust) => Some(rust.build.manifest_declared.as_path()),
        _ => None,
    })
    .collect()
}

/// A warning for each package in `promises` that `section` holds no entry of its own for, given
/// with why it needs one.
fn unpromised(section: &Section, promises: &BTreeMap<String, &str>) -> Vec<Diagnostic> {
    let names: Vec<String> = promises.keys().cloned().collect();
    let missing = fastgate_reuse::whole::missing(section, &names);
    let warning = |name: &str| {
        let cause = format!(
            "`{FILE}`: the package `{name}` {}. An edit to one that the target's boundary leaves \
             out, such as a document or an ignored file, keeps the pass. Name those files in an \
             entry of its own for `{name}`, or write `\"{name}\" = []` when there are none",
            promises[name]
        );
        Diagnostic::warning(&READS_TABLE_BAD, cause)
    };
    missing.into_iter().map(warning).collect()
}

/// An error for each glob that matches no tracked and no changed file. A change that removes the
/// last file of a glob still matches it.
pub(super) fn unmatched(
    readers: &DataReaders,
    tracked: &[String],
    changed: &[String],
) -> Vec<Diagnostic> {
    let Some(globs) = readers.globs() else {
        return Vec::new();
    };
    let mut seen = vec![false; readers.entries().count()];
    for path in tracked.iter().chain(changed) {
        for index in globs.matching(path) {
            seen[index] = true;
        }
    }
    let entries = readers.entries().zip(seen).filter(|(_, seen)| !seen);
    entries
        .map(|((files, _), _)| {
            Diagnostic::error(
                &DATA_READER_MISSING,
                format!("the `data-readers` glob `{}` matches no file", files.glob),
            )
            .at(files.source.clone())
        })
        .collect()
}

/// The first of the changed `data` files when this change is one of those that run every package.
/// The files alone decide, so a run and its worker agree, and the same change is always judged the
/// same way.
pub(super) fn drawn<'a>(data: &[&ChangedPath<'a>]) -> Option<&'a str> {
    let mut digest = Sha256::new();
    for file in data {
        digest.update((file.name.len() as u64).to_le_bytes());
        digest.update(file.name);
        let mut bytes = Vec::new();
        if file.absolute.is_file()
            && let Ok(open) = File::open(&file.absolute)
        {
            // A file that cannot be read whole still gives both ends the same bytes.
            let _ = open.take(DRAWN_BYTES).read_to_end(&mut bytes);
        }
        digest.update(bytes);
    }
    let digest = digest.finalize();
    let (number, _) = digest.split_first_chunk::<8>()?;
    let drawn = u64::from_le_bytes(*number) % ONE_IN == 0;
    data.first().filter(|_| drawn).map(|file| file.name)
}

#[cfg(test)]
mod tests {
    use super::{ChangedPath, ONE_IN, drawn};
    use std::path::PathBuf;

    #[test]
    fn about_one_change_in_a_hundred_is_drawn_and_always_the_same_one() {
        let names: Vec<_> = (0..20_000).map(|at| format!("a/data/{at}.txt")).collect();
        let draw = |name| {
            let absolute = PathBuf::from("/nowhere").join(name);
            drawn(&[&ChangedPath { name, absolute }])
        };
        let first: Vec<_> = names.iter().filter_map(|name| draw(name)).collect();
        let again: Vec<_> = names.iter().filter_map(|name| draw(name)).collect();
        assert_eq!(first, again);
        let expected = names.len() / usize::try_from(ONE_IN).unwrap();
        assert!((expected / 2..expected * 2).contains(&first.len()));
    }
}
