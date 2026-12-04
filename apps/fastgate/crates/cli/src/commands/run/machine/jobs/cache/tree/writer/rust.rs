//! Publish Rust case questions only after the exact worker and its evidence retired.

mod rebuild;
use super::{Begun, Prepared, State, now, proof, recipe::rust};
use crate::{
    commands::run::machine::jobs::{Driver, reports::Packet},
    frame::worker::RustTreeEvidence,
};
use fastgate_answer::{Memo, NoLease};
use fastgate_home::CaseKeys;
use fastgate_observe::{QuestionLog, ordinary::InputStamp};
use fastgate_reuse::{
    Attempt, Completed, CutCaseDraft, CutLabel, CutTargetDraft, CutUnit, Disposition, Outcome,
    PassDetails, Verdict, Writer,
};
use fastgate_run::contract::RustCaseMode;
use fastgate_tree::{Counts, Coverage, Digest};
use fastgate_walk::{CargoScratch, ProducedImage, Refusal, Walked};
use std::{collections::BTreeMap, path::Path};

impl<'s> State<'s> {
    pub(super) fn finish_rust(
        &mut self,
        driver: &Driver<'_, '_, '_>,
        target: &str,
        packet: &Packet,
        evidence: Option<&RustTreeEvidence>,
        begun: Begun<'s>,
    ) -> Result<Disposition, String> {
        if let Some(sample) = begun.sample
            && proof::verified_green_counts(driver, target, packet)
                .is_some_and(|counts| counts.passed != sample.counts.0)
        {
            return begun.refuse_count_change("the sampled Rust target's passing count differed");
        }
        let drafted = self.rust_column(driver, target, packet, evidence, &begun);
        let failed = proof::disagreed(packet);
        let outcome = if failed {
            Outcome::Completed(Completed {
                walk: Err(&Refusal::NoQuestions),
                witness: &[],
                facts: &rust::facts(),
                allow_old_external: false,
                verdict: Verdict::Failed,
            })
        } else {
            Outcome::Partial
        };
        let disposition = self.finish_attempt(begun.attempt, outcome)?;
        if failed {
            return Ok(disposition);
        }
        let draft = drafted?;
        let key = draft.weak;
        self.writer
            .as_mut()
            .ok_or("the Rust test tree writer is missing")?
            .record_cut_target(draft)
            .map_err(|why| why.cause)?;
        Ok(Disposition::Pass(key))
    }

    fn rust_column(
        &mut self,
        driver: &Driver<'_, '_, '_>,
        target: &str,
        packet: &Packet,
        evidence: Option<&RustTreeEvidence>,
        begun: &Begun<'s>,
    ) -> Result<CutTargetDraft, String> {
        let Prepared::Rust(prepared) = &begun.prepared else {
            return Err("the test run did not have a Rust case recipe".into());
        };
        let evidence = evidence.ok_or("the run supplied no complete Rust recording")?;
        if packet.exit != 0
            || !packet.worker.document["stopped"].is_null()
            || evidence.identity.target != target
            || evidence.identity.lane != RustTreeEvidence::LANE
            || packet.worker.document["run_id"] != evidence.identity.run_id
            || evidence.retained.is_none()
            || evidence.evidence.mode != prepared.mode
            || !evidence.evidence.valid_mode()
            || u64::try_from(evidence.evidence.started_unix_ns / 1_000_000)
                .ok()
                .is_none_or(|started| started < begun.started || started > now())
        {
            return Err("the Rust recording does not match the retired passing job".into());
        }
        if !proof::recipe_unchanged(driver) {
            return Err("the Rust settings changed while the target ran".into());
        }
        let walks = Recorded { driver, prepared };
        let mut credit = Credit {
            writer: self
                .writer
                .as_mut()
                .ok_or("the Rust test tree writer is missing")?,
            attempt: &begun.attempt,
            weak: begun.weak,
            memo: &mut self.memo,
            started: begun.started,
            finished: now().max(begun.started),
            run: &evidence.identity.run_id,
            allow_old_external: !driver.work.landing_reuse,
        };
        let keys = driver.home.case_keys().map_err(|why| why.cause)?;
        build_column(evidence, &keys, &walks, &mut credit, &begun.cut_passes)
    }
}

/// The post-retirement walk uses the same dated answers and privacy policy as whole tests.
struct Recorded<'a, 'd, 'w, 'q> {
    driver: &'a Driver<'d, 'w, 'q>,
    prepared: &'a rust::Rust,
}

impl Recorded<'_, '_, '_, '_> {
    fn walk_case(&self, log: &QuestionLog, image: &ProducedImage) -> Result<Walked, String> {
        if log.root() != self.prepared.roots.checkout() {
            return Err("a Rust recording names a different checkout".into());
        }
        self.private_walk(fastgate_walk::walk_rust_case(
            log,
            &self.prepared.roots,
            image,
        ))
    }

    fn private_walk(&self, walked: Result<Walked, Refusal>) -> Result<Walked, String> {
        let private = fastgate_run::session::run_redactor(
            &self.driver.work.loaded.config,
            self.driver.work.filter,
        );
        let walked = walked.map_err(|why| private.apply(&why.to_string()))?;
        if walked.has_private_names(|name| private.apply(name) != name) {
            return Err(Refusal::PrivateValue.to_string());
        }
        Ok(walked)
    }

    fn producer(
        &self,
        evidence: &RustTreeEvidence,
        images: &BTreeMap<&Path, ProducedImage>,
    ) -> Result<Walked, String> {
        let producer = &evidence.evidence;
        let log = producer
            .producer
            .as_ref()
            .ok_or("the Rust producer did not supply a recording")?;
        if log.cwd() != self.prepared.cwd
            || log.root() != self.prepared.roots.checkout()
            || !producer
                .producer_workspace
                .starts_with(self.prepared.roots.checkout())
        {
            return Err("the Cargo recording does not span this Rust attempt".into());
        }
        if log.recorded_launches() != Some([self.prepared.launch_facts].as_slice()) {
            return Err("the recorded Rust producer launch facts did not match its recipe".into());
        }
        let [target, build] = evidence
            .retained_producer
            .as_ref()
            .ok_or("the retired Rust producer did not retain its generation")?
            .artifact_paths()
            .map_err(|why| why.to_string())?;
        let roots = self
            .prepared
            .roots
            .clone()
            .with_artifacts("rust-target", &target)
            .and_then(|roots| roots.with_artifacts("rust-build", &build))
            .map_err(|why| why.to_string())?;
        let discovery = producer
            .discovery_execs
            .iter()
            .map(|exec| {
                let image = images
                    .get(exec.path.as_path())
                    .ok_or("Rust discovery used an unverified executable")?;
                Ok((exec.order, exec.pid, image))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let artifacts = BTreeMap::new();
        let cargo = CargoScratch {
            workspace: &producer.producer_workspace,
            artifacts: &artifacts,
        };
        self.private_walk(fastgate_walk::walk_rust_producer(
            log, &roots, cargo, discovery,
        ))
    }
}

struct Credit<'w, 's> {
    writer: &'w mut Writer<'s>,
    attempt: &'w Attempt<'s>,
    memo: &'w mut Memo,
    weak: Digest,
    started: u64,
    finished: u64,
    run: &'w str,
    allow_old_external: bool,
}

impl Credit<'_, '_> {
    fn fold(&mut self, walk: &Walked) -> Result<(CutUnit, Vec<CutLabel>), String> {
        let shape = walk.shape();
        let weak = rust::class_weak(self.weak, shape.digest());
        let result = self.writer.credit_cut_unit(
            self.attempt,
            weak,
            &Completed {
                walk: Ok(walk),
                witness: &[],
                facts: &rust::facts(),
                allow_old_external: self.allow_old_external,
                verdict: Verdict::Passed(PassDetails {
                    coverage: &Coverage::new(),
                    counts: Counts {
                        passed: 1,
                        ..Counts::default()
                    },
                    run: self.run,
                    started_ms: self.started,
                    finished_ms: self.finished,
                    version: None,
                }),
            },
            self.memo,
            &NoLease,
        );
        let unit = result
            .map_err(|why| why.cause)?
            .ok_or("the Rust question answers did not span the run")?;
        let labels = shape
            .labels()
            .map(|id| CutLabel {
                unit,
                ordinal: id.index() as u32,
            })
            .collect();
        Ok((unit, labels))
    }
}

fn build_column(
    recorded: &RustTreeEvidence,
    keys: &CaseKeys,
    walks: &Recorded<'_, '_, '_, '_>,
    credit: &mut Credit<'_, '_>,
    previous: &BTreeMap<fastgate_cut::CaseId, CutCaseDraft>,
) -> Result<CutTargetDraft, String> {
    let evidence = &recorded.evidence;
    let images = verified_executables(walks.prepared.roots.checkout(), &evidence.executables);
    let column = match evidence.mode {
        RustCaseMode::TracedProducer => {
            let producer = walks.producer(recorded, &images)?;
            let (unit, common) = credit.fold(&producer)?;
            let log = evidence
                .producer
                .as_ref()
                .ok_or("no retired Cargo recording")?;
            ProducerRows {
                common,
                rebuild: rebuild::classify(log, &producer, unit),
                unit: Some(unit),
            }
        }
        RustCaseMode::RetiredExecutables => {
            if evidence.producer.is_some() || recorded.retained_producer.is_some() {
                return Err("a runtime Rust column carried producer evidence".into());
            }
            ProducerRows::default()
        }
    };
    let cases = build_cases(
        recorded,
        keys,
        walks,
        credit,
        previous,
        &images,
        column.unit,
    )?;
    Ok(CutTargetDraft {
        weak: credit.weak,
        common: column.common,
        rebuild: column.rebuild,
        cases,
    })
}

#[derive(Default)]
struct ProducerRows {
    common: Vec<CutLabel>,
    rebuild: Vec<CutLabel>,
    unit: Option<CutUnit>,
}

fn build_cases(
    recorded: &RustTreeEvidence,
    keys: &CaseKeys,
    walks: &Recorded<'_, '_, '_, '_>,
    credit: &mut Credit<'_, '_>,
    previous: &BTreeMap<fastgate_cut::CaseId, CutCaseDraft>,
    images: &BTreeMap<&Path, ProducedImage>,
    common_unit: Option<CutUnit>,
) -> Result<Vec<CutCaseDraft>, String> {
    let evidence = &recorded.evidence;
    let records = evidence
        .cases
        .iter()
        .map(|case| (&case.id, case))
        .collect::<BTreeMap<_, _>>();
    if records.len() != evidence.cases.len() {
        return Err("the Rust recording repeated a case".into());
    }
    let mut cases = Vec::with_capacity(recorded.inventory.len());
    for case in &recorded.inventory {
        let id = fastgate_cut::CaseId(keys.case_digest(&case.0));
        let digest = case
            .group()
            .and_then(|group| evidence.cohort_digests.get(group));
        if let Some(saved) = previous.get(&id) {
            if digest.copied() != Some(saved.cohort.0) {
                return Err("the Rust executable changed before case credit settled".into());
            }
            cases.push((id, Some(saved.clone())));
            continue;
        }
        let proved = records.get(case).zip(digest).and_then(|(row, digest)| {
            let image = images.get(row.executable.as_path())?;
            let walk = walks.walk_case(&row.observation, image).ok()?;
            let (class, asked) = credit.fold(&walk).ok()?;
            Some(CutCaseDraft {
                id,
                class,
                asked,
                pass: Some(credit.finished / 1_000),
                cohort: Digest(*digest),
            })
        });
        cases.push((id, proved));
    }
    complete_inventory(cases, common_unit)
}

fn complete_inventory(
    cases: Vec<(fastgate_cut::CaseId, Option<CutCaseDraft>)>,
    common_unit: Option<CutUnit>,
) -> Result<Vec<CutCaseDraft>, String> {
    let first = cases
        .iter()
        .find_map(|(_, row)| row.as_ref())
        .ok_or("the Rust recording supplied no proved passing cases")?;
    // A seal needs a real class for every inventory row and identical postings within
    // each class. The absent pass and cohort below still require this case to run.
    let (class, asked) = common_unit.map_or_else(
        || (first.class, first.asked.clone()),
        |common| (common, Vec::new()),
    );
    Ok(cases
        .into_iter()
        .map(|(id, row)| {
            row.unwrap_or_else(|| CutCaseDraft {
                id,
                class,
                asked: asked.clone(),
                pass: None,
                cohort: Digest::default(),
            })
        })
        .collect())
}

fn verified_executables<'a>(
    root: &Path,
    saved: &'a [InputStamp],
) -> BTreeMap<&'a Path, ProducedImage> {
    saved
        .iter()
        .filter_map(|stamp| Some((stamp.key().0, ProducedImage::pin(root, stamp).ok()?)))
        .collect()
}
