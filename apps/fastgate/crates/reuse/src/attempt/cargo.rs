//! Cargo carries validated per-crate inputs forward as ordinary, flat tree evidence.

mod answers;

use self::answers::{combine, subset};
use super::{Attempt, Completed, PassDetails, Settlement, Verdict, not_stored};
use crate::batch::{CheckedInputs, ImportedProof};
use crate::checkout_facts;
use fastgate_answer::{Kind as LiveKind, Memo, Moment, Root as Pinned, Stamp};
use fastgate_tree::{
    Answer, Ask, Coverage, Digest, Facts, Label, Lane, PassRecord, Projection, Result, Root, Shape,
    ShapeBuilder,
};
use fastgate_walk::{RunStart, Walked};
use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Rebuilt crate recipe keys and their positively checked sources, and the admitted inputs of
/// crates that Cargo skipped. Every rebuilt key uses its own recipe domain.
pub struct CargoProofs<'a> {
    pub rebuilt: &'a BTreeMap<Digest, BTreeSet<Label>>,
    /// Measured execution environments for the subset of rebuilt keys that ran build scripts.
    pub script_environments: &'a BTreeMap<Digest, Digest>,
    pub reused: &'a [CheckedInputs],
    /// Sampled after the current producer retired and before validating any reused proof.
    pub retired: Option<&'a Moment>,
}

impl CargoProofs<'_> {
    pub(super) fn imports(&self, checkout: Digest) -> fastgate_diag::Result<Vec<ImportedProof>> {
        self.reused
            .iter()
            .map(|input| {
                if input.checkout != checkout {
                    return Err(not_stored("an imported Cargo proof names another checkout"));
                }
                let mark = input.publication_proof()?;
                if !self
                    .retired
                    .is_some_and(|retired| retired.is_before(&mark.started))
                {
                    return Err(not_stored(
                        "an imported Cargo proof was read before retirement",
                    ));
                }
                Ok(mark)
            })
            .collect()
    }
}

/// Unions the fresh and imported questions for the adapter's coverage check. Preparing the
/// attempt still requires compatible answers and proof that they held across the run.
pub fn combined_cargo_shape(fresh: &Shape, reused: &[CheckedInputs]) -> Result<Shape> {
    if reused.is_empty() {
        return Ok(fresh.clone());
    }
    let mut builder = ShapeBuilder::new();
    for shape in std::iter::once(fresh).chain(reused.iter().map(|proof| &proof.shape)) {
        for id in shape.labels() {
            builder.ask(&shape.label(id), shape.ask(id))?;
        }
    }
    builder.finish()
}

pub(super) struct Answers {
    pub shape: Shape,
    pub answers: Vec<Answer>,
    pub stamps: Vec<Option<Stamp>>,
    pub lane: Lane,
}

pub(super) struct Companion {
    pub(crate) shape: Shape,
    pub(crate) record: PassRecord,
    pub(crate) coverage: Coverage,
}

impl Attempt<'_> {
    pub(super) fn credit_cargo(
        &self,
        walked: &Walked,
        run: &Completed<'_>,
        fresh: Answers,
        whole_facts: &Facts,
        proofs: &CargoProofs<'_>,
        memo: &Memo,
    ) -> fastgate_diag::Result<Settlement> {
        let Verdict::Passed(passed) = &run.verdict else {
            return Err(not_stored("only a passing run can credit Cargo proofs"));
        };
        let bound = checkout_facts(run.facts, self.checkout).map_err(not_stored)?;
        let combined;
        let (whole, facts) = if proofs.reused.is_empty() {
            (&fresh, whole_facts)
        } else {
            combined = combine(&fresh, proofs.reused, self.start).map_err(not_stored)?;
            (&combined, &bound)
        };
        let mut settlement = self.pass_answers(walked, whole, facts, passed, memo)?;
        settlement.companions = self.cargo_companions(walked, whole, proofs, passed, &bound)?;
        Ok(settlement)
    }

    fn cargo_companions(
        &self,
        walked: &Walked,
        whole: &Answers,
        proofs: &CargoProofs<'_>,
        passed: &PassDetails<'_>,
        facts: &Facts,
    ) -> fastgate_diag::Result<Vec<Companion>> {
        let Some(groups) = walked.group_shapes() else {
            return Ok(Vec::new());
        };
        if whole.lane.projection() != Projection::Portable {
            return Ok(Vec::new());
        }
        proofs
            .rebuilt
            .iter()
            .filter_map(|(weak, labels)| Some((weak, labels, groups.get(weak)?)))
            .map(|(weak, labels, group)| {
                // Even a rebuilt crate can use the admitted imports transitively.
                let included = combined_cargo_shape(group, proofs.reused).map_err(not_stored)?;
                let group = subset(whole, &included).map_err(not_stored)?;
                self.cargo_companion(
                    *weak,
                    labels,
                    group,
                    passed,
                    facts,
                    proofs.script_environments.get(weak).copied(),
                )
            })
            .collect()
    }

    fn cargo_companion(
        &self,
        weak: Digest,
        labels: &BTreeSet<Label>,
        group: Answers,
        passed: &PassDetails<'_>,
        facts: &Facts,
        script_environment: Option<Digest>,
    ) -> fastgate_diag::Result<Companion> {
        let coverage = companion_coverage(passed.coverage, labels, &group.shape)?;
        let mut fold = group.fold_portable().map_err(not_stored)?;
        let root = fold.root(facts).map_err(not_stored)?;
        let mut record = self.pass_record(
            weak,
            (group.shape.digest(), root),
            group.lane,
            passed,
            &coverage,
        )?;
        record.script_environment = script_environment;
        Ok(Companion {
            shape: group.shape,
            record,
            coverage,
        })
    }
}

fn companion_coverage(
    whole: &Coverage,
    labels: &BTreeSet<Label>,
    shape: &Shape,
) -> fastgate_diag::Result<Coverage> {
    let mut coverage = Coverage::new();
    let mut held = BTreeSet::new();
    for (check, checked) in whole.rows() {
        for label in labels.intersection(checked) {
            held.insert(label);
            coverage.cover(check, label.clone()).map_err(not_stored)?;
        }
    }
    if held.len() != labels.len() {
        return Err(not_stored(
            "the rebuilt crate lacks complete checked sources",
        ));
    }
    coverage.check(shape).map_err(not_stored)?;
    Ok(coverage)
}

pub(super) fn audit_witness(
    walked: &Walked,
    witness: &[PathBuf],
    start: RunStart,
    imported: &[CheckedInputs],
) -> fastgate_diag::Result<()> {
    if imported.is_empty() {
        return walked.audit_witness(witness);
    }
    let pinned = Pinned::pin(walked.checkout()).ok();
    let fresh: Vec<_> = witness
        .iter()
        .filter(|path| {
            !pinned
                .as_ref()
                .is_some_and(|root| imported_read(root, path, start, imported))
        })
        .cloned()
        .collect();
    walked.audit_witness(&fresh)
}

fn imported_read(root: &Pinned, path: &Path, start: RunStart, imported: &[CheckedInputs]) -> bool {
    let path = path.strip_prefix(root.path()).unwrap_or(path);
    let Ok(label) = Label::new(Root::Checkout, path.as_os_str().as_bytes()) else {
        return false;
    };
    let Some(stamp) = imported
        .iter()
        .find_map(|proof| read_stamp(proof, &label, start))
    else {
        return false;
    };
    // A no-link lookup proves that the exact witness name reaches this ordinary file. The
    // fresh walker handles witnesses that resolve through a symlink or another root.
    root.stat(path).is_ok_and(|current| current == stamp)
}

fn read_stamp(proof: &CheckedInputs, label: &Label, start: RunStart) -> Option<Stamp> {
    let id = proof.shape.find(label)?;
    let stamp = (*proof.stamps.get(id.index())?)?;
    let Answer::Present(object) = proof.answers.get(id.index())? else {
        return None;
    };
    (proof.shape.ask(id).contains(Ask::READ)
        && object.content.is_some()
        && stamp.kind() == LiveKind::File
        && start.settled_before(&stamp))
    .then_some(stamp)
}

pub(super) fn validate_imports(
    store: &fastgate_passes::Store,
    imports: &[ImportedProof],
) -> fastgate_diag::Result<()> {
    if imports.is_empty() {
        return Ok(());
    }
    let mut keys = imports
        .iter()
        .flat_map(|proof| proof.keys.iter().copied())
        .collect::<Vec<_>>();
    let mut recipes = imports.iter().map(|proof| proof.weak).collect::<Vec<_>>();
    keys.sort_unstable();
    keys.dedup();
    recipes.sort_unstable();
    recipes.dedup();
    let latest = store.cut(&recipes, &keys)?;
    for proof in imports {
        for key in proof.keys.iter() {
            proof
                .cut
                .admits(&latest, &proof.weak, key)
                .map_err(not_stored)?;
        }
    }
    Ok(())
}

pub(super) use self::answers::from_walk as fresh_answers;
