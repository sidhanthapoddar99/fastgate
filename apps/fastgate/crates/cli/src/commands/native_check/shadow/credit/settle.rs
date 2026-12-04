//! Compare the observed verdict and give only eligible, retired records to the shared writer.

use super::{Begun, Prediction, Writer, cargo_warm, now_ms};
use crate::commands::native_check::{cache, shadow, tree};
use fastgate_answer::{Memo, NoLease};
use fastgate_config::Loaded;
use fastgate_lint::{Job, Status, UnitResult};
use fastgate_reuse::{Attempt, Completed, Disposition, Outcome, PassDetails, Verdict};
use fastgate_run::process::redact::Redactor;
use fastgate_tree::{Ask, Counts, Coverage, Digest, Label, Root};
use std::path::PathBuf;

pub(super) struct Staged<'s> {
    target: String,
    begun: Result<Begun<'s>, String>,
    observed: Observed,
}

struct Observed {
    walk: shadow::Walk,
    verdict: Fresh,
    witness: Vec<PathBuf>,
    finished_ms: u64,
    cargo: cargo_warm::Derived,
}

enum Fresh {
    Passed {
        coverage: Result<Coverage, String>,
        counts: Counts,
        version: Option<String>,
    },
    PassedWithFindings,
    Failed,
    Incomplete,
}

struct Note {
    tree: &'static str,
    comparison: &'static str,
    disagreed: bool,
    why: String,
    validate_ms: u64,
}

impl<'s> Staged<'s> {
    pub(super) fn new(
        loaded: &Loaded,
        job: &Job<'_>,
        begun: Result<Begun<'s>, String>,
        result: Option<&UnitResult>,
        mut walk: shadow::Walk,
        launch: Option<Result<(), String>>,
        cargo: cargo_warm::Derived,
    ) -> Self {
        if walk.is_ok()
            && let Some(Err(why)) = launch
        {
            walk = Err(why);
        }
        let verdict = Fresh::of(loaded, job, result, &walk, &cargo);
        let witness = result
            .into_iter()
            .flat_map(|unit| {
                unit.covered_paths()
                    .union(unit.input_witness())
                    .map(PathBuf::from)
            })
            .collect();
        Self {
            target: job.unit.name.clone(),
            begun,
            observed: Observed {
                walk,
                verdict,
                witness,
                finished_ms: now_ms(),
                cargo,
            },
        }
    }

    fn settle(
        self,
        policy: (Option<&str>, bool),
        writer: &mut fastgate_reuse::Writer<'s>,
        memo: &mut Memo,
        run: &str,
        store: &fastgate_passes::Store,
    ) -> (String, Note) {
        let note = match self.begun {
            Ok(begun) => settle_one(begun, self.observed, policy, writer, memo, run, store),
            Err(why) => Note {
                tree: "unkeyable",
                comparison: "unavailable",
                disagreed: false,
                why,
                validate_ms: 0,
            },
        };
        (self.target, note)
    }
}

impl Fresh {
    fn of(
        loaded: &Loaded,
        job: &Job<'_>,
        result: Option<&UnitResult>,
        walk: &shadow::Walk,
        cargo: &cargo_warm::Derived,
    ) -> Self {
        let Some(result) = result else {
            return Self::Incomplete;
        };
        match result.status() {
            Status::Passed if !result.findings().is_empty() || !result.problems().is_empty() => {
                Self::PassedWithFindings
            }
            Status::Passed => {
                let paths = result.covered_paths();
                let coverage = match walk {
                    Ok(Ok(walk)) => cargo_coverage(loaded, job, paths, walk.shape(), cargo),
                    Ok(Err(why)) => Err(why.to_string()),
                    Err(why) => Err(why.clone()),
                };
                Self::Passed {
                    coverage,
                    counts: Counts {
                        files: result.files() as u64,
                        checked: result.checked() as u64,
                        ..Counts::default()
                    },
                    version: result.version.clone(),
                }
            }
            Status::Failed => Self::Failed,
            Status::NotRun => Self::Incomplete,
        }
    }
}

fn settle_one<'s>(
    begun: Begun<'s>,
    observed: Observed,
    (refusal, landing): (Option<&str>, bool),
    writer: &mut fastgate_reuse::Writer<'s>,
    memo: &mut Memo,
    run: &str,
    store: &fastgate_passes::Store,
) -> Note {
    let (comparison, prediction) = compare(
        &begun.prediction,
        &observed.verdict,
        refusal.is_none(),
        landing && begun.sampled,
    );
    let disagreed = begun.sampled
        && comparison == "disagreed"
        && !matches!(observed.verdict, Fresh::Incomplete);
    let foreign_key = match &begun.prediction {
        Prediction::Hit(hit)
            if begun.sampled
                && comparison == "agreed"
                && hit.producer_checkout == fastgate_reuse::ProducerCheckout::Other =>
        {
            Some(hit.record.key)
        }
        _ => None,
    };
    let landing_key = match &begun.prediction {
        Prediction::Hit(hit) if landing && begun.sampled && comparison == "agreed" => {
            Some(hit.record.key)
        }
        _ => None,
    };
    let result = if disagreed {
        quarantine_sample(store, &begun.recipe.weak, begun.attempt, writer, memo)
    } else {
        begun.attempt.and_then(|attempt| {
            let (outcome, reason) = outcome(
                &observed,
                &begun.facts,
                run,
                begun.started_ms,
                refusal,
                (
                    comparison == "agreed" && foreign_key.is_none() && landing_key.is_none(),
                    landing,
                ),
            );
            let mut prepared = attempt
                .prepare_cargo(outcome, &observed.cargo.proofs(), memo, &NoLease)
                .map_err(|why| why.cause)?;
            if let Some(key) = foreign_key {
                prepared.mark_cross_clean(key);
            }
            if let Some(key) = landing_key {
                prepared.mark_landing_clean(key);
            }
            writer
                .push(prepared)
                .map(|disposition| describe(disposition, reason))
                .map_err(|why| why.cause)
        })
    };
    let (tree, credit) = result.unwrap_or_else(|why| ("not-stored", why));
    Note {
        tree,
        comparison,
        disagreed,
        validate_ms: begun.validate.as_millis().try_into().unwrap_or(u64::MAX),
        why: format!("shadow {comparison} ({prediction}). {credit}"),
    }
}

fn cargo_coverage(
    loaded: &Loaded,
    job: &Job<'_>,
    paths: &std::collections::BTreeSet<String>,
    fresh: &fastgate_tree::Shape,
    cargo: &cargo_warm::Derived,
) -> Result<Coverage, String> {
    if cargo.reused.is_empty() {
        return tree::coverage(loaded, job, paths, fresh);
    }
    for path in paths {
        let label = Label::new(Root::Checkout, path.as_bytes()).map_err(|why| why.to_string())?;
        if !fresh
            .find(&label)
            .is_some_and(|id| fresh.ask(id).contains(Ask::READ))
            && !cargo.reused_coverage.contains(&label)
        {
            return Err(format!("the reused Cargo proof did not cover {label}"));
        }
    }
    let combined = fastgate_reuse::combined_cargo_shape(fresh, &cargo.reused)
        .map_err(|why| why.to_string())?;
    tree::coverage(loaded, job, paths, &combined)
}

fn quarantine_sample<'s>(
    store: &fastgate_passes::Store,
    weak: &Digest,
    attempt: Result<Attempt<'s>, String>,
    writer: &mut fastgate_reuse::Writer<'s>,
    memo: &mut Memo,
) -> Result<(&'static str, String), String> {
    let why = shadow::sample::DISAGREED;
    store.quarantine(weak, why).map_err(|why| why.cause)?;
    if let Ok(attempt) = attempt {
        let end = attempt
            .prepare(Outcome::Partial, memo, &NoLease)
            .map_err(|why| why.cause)?;
        writer.push(end).map_err(|why| why.cause)?;
    }
    Ok(("quarantined", why.into()))
}

fn compare(
    prediction: &Prediction,
    fresh: &Fresh,
    verified: bool,
    landing_sample: bool,
) -> (&'static str, String) {
    if !verified {
        if landing_sample
            && let Prediction::Hit(hit) = prediction
            && independently_disagrees(hit, fresh)
        {
            return dissent();
        }
        return (
            "unavailable",
            "the native publication checks did not pass".into(),
        );
    }
    match prediction {
        Prediction::Miss(why) => ("miss", why.clone()),
        Prediction::Unavailable(why) => ("unavailable", why.clone()),
        Prediction::Hit(hit) => match fresh {
            Fresh::Passed {
                counts, version, ..
            } if hit.record.counts != *counts || hit.record.version != *version => dissent(),
            Fresh::Passed {
                coverage: Ok(coverage),
                ..
            } if hit.coverage == *coverage => (
                "agreed",
                "the stored pass matches the fresh verdict and coverage".into(),
            ),
            Fresh::Passed {
                coverage: Err(why), ..
            } => ("unavailable", why.clone()),
            Fresh::Incomplete => ("unavailable", "the sampled checker did not complete".into()),
            _ => dissent(),
        },
    }
}

fn independently_disagrees(hit: &fastgate_reuse::Hit, fresh: &Fresh) -> bool {
    match fresh {
        Fresh::Failed | Fresh::PassedWithFindings => true,
        Fresh::Passed {
            counts, version, ..
        } => hit.record.counts != *counts || hit.record.version != *version,
        Fresh::Incomplete => false,
    }
}

fn dissent() -> (&'static str, String) {
    (
        "disagreed",
        "the stored pass differs from the fresh result".into(),
    )
}

fn outcome<'a>(
    observed: &'a Observed,
    facts: &'a fastgate_tree::Facts,
    run: &'a str,
    started_ms: u64,
    refusal: Option<&str>,
    (already_known, landing): (bool, bool),
) -> (Outcome<'a>, (&'static str, String)) {
    let partial = |tree, why| (Outcome::Partial, (tree, why));
    if let Some(why) = refusal {
        return partial("not-stored", why.into());
    }
    let walk = match &observed.walk {
        Ok(walk) => walk.as_ref(),
        Err(why) => return partial("not-recorded", why.clone()),
    };
    let verdict = match &observed.verdict {
        Fresh::Incomplete => return partial("not-stored", "the checker did not complete".into()),
        Fresh::Failed => Verdict::Failed,
        Fresh::PassedWithFindings => {
            return partial(
                "not-stored",
                "the fresh report contains findings or diagnostics".into(),
            );
        }
        Fresh::Passed { .. } if already_known => {
            return partial("not-stored", "the matching pass already exists".into());
        }
        Fresh::Passed {
            coverage: Err(why), ..
        } => return partial("unkeyable", why.clone()),
        Fresh::Passed {
            coverage: Ok(coverage),
            counts,
            version,
        } => Verdict::Passed(PassDetails {
            coverage,
            counts: *counts,
            run,
            started_ms,
            finished_ms: observed.finished_ms.max(started_ms),
            version: version.as_deref(),
        }),
    };
    (
        Outcome::Completed(Completed {
            walk,
            witness: &observed.witness,
            facts,
            allow_old_external: !landing,
            verdict,
        }),
        ("not-stored", String::new()),
    )
}

fn describe(disposition: Disposition, partial: (&'static str, String)) -> (&'static str, String) {
    match disposition {
        Disposition::Pass(_) => ("pass-stored", "the fresh pass was credited".into()),
        Disposition::ShapeOnly(why) => ("shape-only", why),
        Disposition::Refused(_) => (
            "refused",
            "the completed failure refused the recorded key".into(),
        ),
        Disposition::Quarantined(why) | Disposition::Unkeyable(why) => ("unkeyable", why),
        Disposition::Partial => partial,
        Disposition::Cancelled | Disposition::Unretired => (
            "not-stored",
            "the checker did not retire successfully".into(),
        ),
    }
}

pub(super) fn finish(
    mut run: Writer<'_>,
    refusal: Option<&str>,
    cache: &mut cache::Cache<'_>,
    redactor: &Redactor,
    active: bool,
    lease: &fastgate_queue::Lease,
) {
    let notes: Vec<_> = run
        .staged
        .into_iter()
        .map(|unit| {
            unit.settle(
                (refusal, run.landing),
                &mut run.writer,
                &mut run.memo,
                &run.run,
                &run.resources.store,
            )
        })
        .collect();
    let results_bytes = fastgate_cache::maintenance::results_bytes(run.home, run.project);
    run.resources.store.set_results_bytes(
        results_bytes
            .as_ref()
            .copied()
            .unwrap_or(fastgate_passes::PROJECT_CAP_BYTES),
    );
    let published = if lease.is_speculative() {
        crate::commands::pregate::publish(run.home, lease, || run.writer.publish())
            .map(Option::flatten)
    } else {
        run.writer.publish()
    };
    for (unit, mut note) in notes {
        cache.landing_sample_disagreement |= note.disagreed;
        if matches!(note.tree, "pass-stored" | "shape-only") && !matches!(published, Ok(Some(_))) {
            note.tree = "not-stored";
            note.why = match &published {
                Ok(None) => match &results_bytes {
                    Ok(_) => "the tree store did not have room for the segment".into(),
                    Err(why) => format!("legacy results size could not be measured. {why}"),
                },
                Err(why) => format!("tree publication could not be confirmed. {}", why.cause),
                Ok(Some(_)) => unreachable!("the segment was published"),
            };
        }
        if active {
            cache.tree_settled(&unit, note.tree, &note.why);
            continue;
        }
        let mut public = shadow::named_note(&unit, note.tree, note.comparison, &note.why, redactor);
        public.validate_ms = note.validate_ms;
        cache.batch.notes.push(public);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_home::{Home, Located, ProjectId, Source};
    use fastgate_passes::Checkout;

    #[test]
    fn a_verified_sample_disagreement_quarantines_even_if_enrolment_failed() {
        let scratch = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target");
        std::fs::create_dir_all(&scratch).unwrap();
        let fixture = tempfile::tempdir_in(scratch.canonicalize().unwrap()).unwrap();
        let checkout = Checkout::of(fixture.path()).unwrap();
        let home = Home::open(&Located {
            path: fixture.path().join("home"),
            source: Source::Variable,
        })
        .unwrap();
        let project = ProjectId::explicit("sample-enrolment").unwrap();
        let store = fastgate_reuse::open_store(&home, &project).unwrap();
        let mut writer = fastgate_reuse::Writer::new(&store, &checkout);
        let weak = Digest::of(b"sampled recipe");
        let note = quarantine_sample(
            &store,
            &weak,
            Err("the inputs could not be enrolled".into()),
            &mut writer,
            &mut Memo::new(),
        )
        .unwrap();
        assert_eq!(note.0, "quarantined");
        assert!(store.is_quarantined(&weak).unwrap());
    }
}
