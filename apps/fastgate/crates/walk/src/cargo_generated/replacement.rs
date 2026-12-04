//! Admit only the authenticated compiler's exact temporary-to-final replacement.

use super::output_touches::{Binding, Events, Write, matches_stamp, scan};
use super::replay::{Generation, Namespace, OpenOrder};
use super::{CargoReplacementEvidence, absent, plain};
use fastgate_answer::{Root, Stamp};
use fastgate_observe::{Question, QuestionLog};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::Path;

#[derive(Default)]
pub(super) struct Candidates<'a>(BTreeMap<&'a Path, (&'a CargoReplacementEvidence, Events)>);

impl<'a> Candidates<'a> {
    pub(super) fn read(
        log: &QuestionLog,
        root: &Root,
        trace: &[&Question],
        replacements: &'a [CargoReplacementEvidence],
        ambiguous: &BTreeSet<&Path>,
    ) -> Self {
        let mut candidates = replacements
            .iter()
            .filter(|evidence| {
                !ambiguous.contains(evidence.destination.as_path()) && eligible(root, evidence)
            })
            .map(|evidence| {
                (
                    evidence.destination.as_path(),
                    (
                        evidence,
                        Events::new(
                            Write::Rename(evidence.renamed),
                            evidence.unlinked,
                            &evidence.calls,
                        ),
                    ),
                )
            })
            .collect();
        scan(log, trace.iter().copied(), &mut candidates);
        Self(candidates)
    }

    pub(super) fn rename_stamp(
        &self,
        log: &QuestionLog,
        namespace: &Namespace,
        source: &Path,
        destination: &Path,
        rename: OpenOrder,
        file: &Generation,
    ) -> Option<Stamp> {
        let proof = self.find(destination)?;
        let directory = source.parent()?;
        (proof.renamed == rename
            && proof.source == source
            && proof.created == (file.identity, file.creator)
            && file.earlier.is_empty()
            && log.verified_cargo_call(rename.0, rename.1)
            && proof
                .unlinked
                .is_none_or(|(order, pid)| log.verified_cargo_call(order, pid))
            && namespace.made_then_removed(
                directory,
                proof.directory_created,
                proof.directory_removed,
            )
            && namespace.directory_lifetime(log, directory, rename) == Some(true)
            && namespace.owns_listing(directory)
            && namespace.direct_ancestors(log, destination, rename))
        .then_some(proof.retired)
    }

    pub(super) fn binding(&self, path: &Path, file: &Generation, stamp: Stamp) -> Option<Binding> {
        let evidence = self.find(path)?;
        let [prior] = file.earlier.as_slice() else {
            return None;
        };
        if file.replacement.as_deref() != Some(&stamp)
            || prior.path != evidence.source
            || prior.at != evidence.renamed
        {
            return None;
        }
        self.0.get(path)?.1.binding(stamp)
    }

    fn find(&self, path: &Path) -> Option<&'a CargoReplacementEvidence> {
        let (evidence, events) = self.0.get(path)?;
        events.complete().then_some(*evidence)
    }
}

fn eligible(root: &Root, proof: &CargoReplacementEvidence) -> bool {
    let [directory, create, rename, remove] = [
        proof.directory_created,
        proof.created,
        proof.renamed,
        proof.directory_removed,
    ];
    proof.source != proof.destination
        && [proof.source.as_path(), proof.destination.as_path()]
            .into_iter()
            .all(|path| {
                plain(path)
                    && path.starts_with(root.path())
                    && matches!(
                        path.extension().and_then(OsStr::to_str),
                        Some("rmeta" | "rlib")
                    )
            })
        && [directory.1, create.1, remove.1]
            .iter()
            .all(|pid| *pid == rename.1)
        && directory.0 < create.0
        && create.0 < rename.0
        && rename.0 < remove.0
        && proof
            .unlinked
            .is_none_or(|(order, pid)| create.0 < order && order < rename.0 && pid == rename.1)
        && proof
            .source
            .parent()
            .is_some_and(|temporary| absent(root, temporary))
        && matches_stamp(root, &proof.destination, proof.retired)
}
