//! Cargo artifact paths and proof of the entries made during one recorded run.

use super::Walker;
use super::changes::{normal, spelled};
use crate::live::{Spot, Step, Trail};
use crate::{CargoGeneratedOpens, Roots};
use fastgate_answer::Stamp;
use fastgate_observe::{Kernel, Question, QuestionLog};
use std::path::Path;

pub(super) fn makes_bytes(call: &Question, path: &Path) -> bool {
    !call.flag("O_PATH")
        && (call.flag("O_TRUNC") || call.flag("O_CREAT") && call.flag("O_EXCL"))
        && matches!(&call.kernel, Some(Kernel::Path(actual)) if normal(actual) == path)
}

pub(super) fn generated(log: &QuestionLog, roots: &Roots) -> Vec<CargoGeneratedOpens> {
    roots
        .artifact_dirs()
        .map(|root| CargoGeneratedOpens::read(log, root))
        .collect()
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DirectoryEvidence {
    Ordinary,
    Created,
    Written,
}

pub(super) fn directory_metadata<'a>(
    question: &'a Question,
    trail: &Trail,
    proofs: &'a [CargoGeneratedOpens],
) -> impl Fn(&Spot, &Stamp) -> DirectoryEvidence + 'a {
    let direct = !trail
        .steps
        .iter()
        .any(|step| matches!(step, Step::Link { .. }));
    move |spot, stamp| {
        if !direct {
            return DirectoryEvidence::Ordinary;
        }
        for proof in proofs {
            if proof.created_directory(question, &spot.path).as_ref() == Some(stamp) {
                return DirectoryEvidence::Created;
            }
            if proof.written_directory(question, &spot.path).as_ref() == Some(stamp) {
                return DirectoryEvidence::Written;
            }
        }
        DirectoryEvidence::Ordinary
    }
}

impl Walker<'_, '_> {
    pub(super) fn generated(&mut self, question: &Question) -> bool {
        let Some(stamp) = self
            .generated
            .iter()
            .find_map(|proof| proof.witness(question))
        else {
            return self
                .generated
                .iter()
                .any(|proof| proof.replayed_lookup(question));
        };
        if let Some(stamp) = stamp {
            self.collect.generated(&spelled(question), stamp);
        }
        true
    }
}
