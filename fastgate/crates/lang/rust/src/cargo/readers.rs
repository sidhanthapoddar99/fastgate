//! Whether what a Rust target says about the readers of its data files still fits the project.

use super::ChangedPath;
use super::catalog::Catalog;
use super::scope::{automatic_scope, data_readers};
use fastgate_diag::{
    Diagnostic, codes::select::DATA_READER_MISSING, codes::select::READS_TABLE_BAD,
};
use fastgate_reuse::table::{FILE, Section};
use fastgate_workspace::config::{DataReaders, Loaded};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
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
        let Some(build) = automatic_scope(run) else {
            found.push(Diagnostic::warning(
                &DATA_READER_MISSING,
                format!(
                    "`target.{name}.data-readers` does nothing, because a run over a change runs \
                     every package of a target that sets `packages`, `features`, `filter`, \
                     `needs`, `env`, `wrap`, `cwd` or the tests to build"
                ),
            ));
            continue;
        };
        match catalog.for_manifest(&build.manifest_declared, true).0 {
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
/// warning for each package that needs an entry of its own and has none.
pub fn check_table(loaded: &Loaded, section: &Section) -> Vec<Diagnostic> {
    // The full graph, which also names the path packages outside each workspace.
    let mut catalog = Catalog::new(&loaded.root, Vec::new(), true);
    let mut verdicts: Option<Vec<Option<String>>> = None;
    let mut promises = BTreeMap::new();
    let mut unlisted = Vec::new();
    for (manifest, doctests) in workspaces(loaded) {
        let Some(graph) = catalog.for_manifest(manifest, true).0 else {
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
        let (promised, doctests) = graph.promises(doctests);
        promises.extend(promised);
        unlisted.extend(doctests);
    }
    let entries = section.entries().iter().zip(verdicts.unwrap_or_default());
    let wrong = entries.filter_map(|(entry, cause)| {
        let cause = format!("`{FILE}`: {}", cause?);
        Some(Diagnostic::error(&READS_TABLE_BAD, cause).at(entry.source.clone()))
    });
    let unlisted = unlisted.into_iter().map(|why| {
        let cause = format!(
            "`{FILE}`: the table narrows no Rust target that runs these doctests, because {why}"
        );
        Diagnostic::warning(&READS_TABLE_BAD, cause)
    });
    let found = wrong.chain(unpromised(section, &promises));
    found.chain(unlisted).collect()
}

/// The manifest of each Rust target's workspace, with whether a target of it runs doctests.
fn workspaces(loaded: &Loaded) -> BTreeMap<&Path, bool> {
    let mut manifests = BTreeMap::<&Path, bool>::new();
    for run in loaded.config.runs.values() {
        if let fastgate_workspace::config::RunKind::Rust(rust) = &run.kind {
            let doctests = manifests.entry(&rust.build.manifest_declared).or_default();
            *doctests |= rust.runs_doctests();
        }
    }
    manifests
}

/// A warning for each package in `promises` that `section` holds no entry of its own for, given
/// with why it needs one.
fn unpromised(section: &Section, promises: &BTreeMap<String, &str>) -> Vec<Diagnostic> {
    let names: Vec<String> = promises.keys().cloned().collect();
    let missing = fastgate_reuse::whole::missing(section, &names);
    let warning = |name: &str| {
        let cause = format!(
            "`{FILE}`: the package `{name}` {}, so the table narrows no target that builds it \
             until it holds an entry of its own for `{name}`, the promise of what it reads \
             outside its folder, even `\"{name}\" = []`",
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
pub(super) fn drawn<'a>(data: &[ChangedPath<'a>]) -> Option<&'a str> {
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
            drawn(&[ChangedPath { name, absolute }])
        };
        let first: Vec<_> = names.iter().filter_map(|name| draw(name)).collect();
        let again: Vec<_> = names.iter().filter_map(|name| draw(name)).collect();
        assert_eq!(first, again);
        let expected = names.len() / usize::try_from(ONE_IN).unwrap();
        assert!((expected / 2..expected * 2).contains(&first.len()));
    }
}
