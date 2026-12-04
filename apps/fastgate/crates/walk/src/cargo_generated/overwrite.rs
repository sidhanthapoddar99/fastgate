//! Exactly attributed in-place rewrites of pre-existing Cargo artifacts.

use super::CargoOverwriteEvidence;
use super::output_touches::{Binding, Events, Write, matches_stamp, scan};
use super::replay::Namespace;
use fastgate_answer::Root;
use fastgate_observe::QuestionLog;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(super) fn read(
    log: &QuestionLog,
    root: &Root,
    namespace: &Namespace,
    evidence: &[CargoOverwriteEvidence],
    ambiguous: &BTreeSet<&Path>,
) -> BTreeMap<PathBuf, Binding> {
    let mut candidates = evidence
        .iter()
        .filter(|proof| eligible(proof, root, namespace, log, ambiguous))
        .map(|proof| {
            let write = if proof.unlinked.is_some() {
                Write::Recreate(proof.opened)
            } else {
                Write::Truncate(proof.opened)
            };
            (
                proof.path.as_path(),
                (proof, Events::new(write, proof.unlinked, &proof.calls)),
            )
        })
        .collect::<BTreeMap<_, _>>();
    scan(
        log,
        log.questions().iter().chain(log.outputs()),
        &mut candidates,
    );
    candidates
        .into_iter()
        .filter_map(|(path, (proof, events))| {
            let binding = events.binding(proof.retired)?;
            matches_stamp(root, path, proof.retired).then(|| (path.to_owned(), binding))
        })
        .collect()
}

fn eligible(
    proof: &CargoOverwriteEvidence,
    root: &Root,
    namespace: &Namespace,
    log: &QuestionLog,
    ambiguous: &BTreeSet<&Path>,
) -> bool {
    !ambiguous.contains(proof.path.as_path())
        && proof
            .unlinked
            .is_none_or(|unlink| unlink.0 < proof.opened.0)
        && !namespace.may_alias(&proof.path)
        && namespace.direct_ancestors(log, &proof.path, proof.opened)
        && matches_stamp(root, &proof.path, proof.retired)
}
