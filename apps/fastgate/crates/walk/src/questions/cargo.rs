//! Cargo artifact paths and proof of the entries made during one recorded run.

use super::Walker;
use super::changes::{normal, spelled};
use crate::live::{Ending, Spot, Step, Trail};
use crate::{CargoGeneratedOpens, NativeEvidence, Refusal, Roots};
use fastgate_answer::{LastLink, Stamp};
use fastgate_observe::{Kernel, Question, QuestionLog};
use fastgate_tree::{Ask, Root};
use std::path::Path;

pub(super) fn makes_bytes(call: &Question, path: &Path) -> bool {
    !call.flag("O_PATH")
        && (call.flag("O_TRUNC") || call.flag("O_CREAT") && call.flag("O_EXCL"))
        && matches!(&call.kernel, Some(Kernel::Path(actual)) if normal(actual) == path)
}

pub(super) fn generated(
    log: &QuestionLog,
    roots: &Roots,
    evidence: NativeEvidence<'_>,
) -> Vec<CargoGeneratedOpens> {
    roots
        .artifact_dirs()
        .map(|root| {
            CargoGeneratedOpens::read_with_evidence(
                log,
                root,
                evidence.replacements,
                evidence.overwrites,
            )
        })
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
    pub(super) fn generated(&mut self, question: &Question) -> Result<bool, Refusal> {
        if !self
            .generated
            .iter()
            .all(CargoGeneratedOpens::has_no_replacements)
        {
            let path = spelled(question);
            if let Some(stamp) = self
                .generated
                .iter()
                .find_map(|proof| proof.replacement_stamp(question, &path))
            {
                self.bind_replacement(question, &path, stamp)?;
                return Ok(true);
            }
            if self
                .generated
                .iter()
                .any(|proof| proof.replacement_call(question, &path))
            {
                return Ok(true);
            }
        }
        let Some(stamp) = self
            .generated
            .iter()
            .find_map(|proof| proof.witness(question))
        else {
            return Ok(self
                .generated
                .iter()
                .any(|proof| proof.replayed_lookup(question)));
        };
        if let Some(stamp) = stamp {
            self.collect.generated(&spelled(question), stamp);
        }
        Ok(true)
    }

    pub(super) fn refuse_replacement_alias(
        &self,
        question: &Question,
        trail: &Trail,
    ) -> Result<(), Refusal> {
        let path = trail.end.path();
        if self.generated.iter().any(|proof| proof.replaced_path(path)) && spelled(question) != path
        {
            return Err(Refusal::Unanswered {
                order: question.order,
                call: question.call,
                path: path.to_owned(),
            });
        }
        Ok(())
    }

    fn bind_replacement(
        &mut self,
        question: &Question,
        path: &Path,
        retired: Stamp,
    ) -> Result<(), Refusal> {
        let trail = self.live.resolve(path, LastLink::Stop)?;
        if !matches!(&trail.end, Ending::Found { spot, stamp }
            if spot.path == path && *stamp == retired)
            || trail
                .steps
                .iter()
                .any(|step| matches!(step, Step::Link { .. }))
        {
            return Err(Refusal::Moved {
                path: path.to_owned(),
            });
        }
        let directory = directory_metadata(question, &trail, self.generated);
        self.steps_for(&trail, &directory)?;
        let (label, _) = self.end(&trail)?;
        if !matches!(label.root(), Root::Artifact(_)) {
            return Err(Refusal::Unanswerable {
                label: label.to_string(),
                field: "compiler replacement output",
            });
        }
        self.collect.ask(&label, Ask::READ)?;
        self.collect.proved_cargo_artifact(label);
        self.verify(question, &trail)
    }
}
