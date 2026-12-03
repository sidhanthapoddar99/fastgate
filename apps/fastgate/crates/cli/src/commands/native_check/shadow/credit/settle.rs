//! Compare the observed verdict and give only eligible, retired records to the shared writer.

use super::{Begun, Prediction, Writer, now_ms};
use crate::commands::native_check::{cache, shadow, tree};
use fastgate_answer::{Memo, NoLease};
use fastgate_config::Loaded;
use fastgate_lint::{Job, Status, UnitResult};
use fastgate_reuse::{Completed, Disposition, Outcome, PassDetails, Verdict};
use fastgate_run::process::redact::Redactor;
use fastgate_tree::{Counts, Coverage};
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
    why: String,
}

impl<'s> Staged<'s> {
    pub(super) fn new(
        loaded: &Loaded,
        job: &Job<'_>,
        begun: Result<Begun<'s>, String>,
        result: Option<&UnitResult>,
        mut walk: shadow::Walk,
        launch: Option<Result<(), String>>,
    ) -> Self {
        if walk.is_ok()
            && let Some(Err(why)) = launch
        {
            walk = Err(why);
        }
        let verdict = Fresh::of(loaded, job, result, &walk);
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
            },
        }
    }

    fn settle(
        self,
        verified: bool,
        writer: &mut fastgate_reuse::Writer<'s>,
        memo: &mut Memo,
        run: &str,
    ) -> (String, Note) {
        let note = match self.begun {
            Ok(begun) => settle_one(begun, self.observed, verified, writer, memo, run),
            Err(why) => Note {
                tree: "unkeyable",
                comparison: "unavailable",
                why,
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
                    Ok(Ok(walk)) => tree::coverage(loaded, job, paths, walk.shape()),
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
    verified: bool,
    writer: &mut fastgate_reuse::Writer<'s>,
    memo: &mut Memo,
    run: &str,
) -> Note {
    let (comparison, prediction) = compare(&begun.prediction, &observed.verdict, verified);
    let result = begun.attempt.and_then(|attempt| {
        let (outcome, reason) = outcome(
            &observed,
            &begun.facts,
            run,
            begun.started_ms,
            verified,
            comparison,
        );
        let prepared = attempt
            .prepare(outcome, memo, &NoLease)
            .map_err(|why| why.cause)?;
        writer
            .push(prepared)
            .map(|disposition| describe(disposition, reason))
            .map_err(|why| why.cause)
    });
    let (tree, credit) = result.unwrap_or_else(|why| ("not-stored", why));
    Note {
        tree,
        comparison,
        why: format!("shadow {comparison} ({prediction}). {credit}"),
    }
}

fn compare(prediction: &Prediction, fresh: &Fresh, verified: bool) -> (&'static str, String) {
    if !verified {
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
            _ => dissent(),
        },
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
    verified: bool,
    comparison: &str,
) -> (Outcome<'a>, (&'static str, String)) {
    let partial = |tree, why| (Outcome::Partial, (tree, why));
    if !verified {
        return partial(
            "not-stored",
            "the native publication checks did not pass".into(),
        );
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
        Fresh::Passed { .. } if comparison == "agreed" => {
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
            allow_old_external: true,
            verdict,
        }),
        ("not-stored", String::new()),
    )
}

fn describe(disposition: Disposition, partial: (&'static str, String)) -> (&'static str, String) {
    match disposition {
        Disposition::Pass(_) => ("pass-stored", "the fresh pass was credited".into()),
        Disposition::ShapeOnly => (
            "shape-only",
            "some answers did not span the fresh run".into(),
        ),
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
    verified: bool,
    cache: &mut cache::Cache<'_>,
    redactor: &Redactor,
) {
    let notes: Vec<_> = run
        .staged
        .into_iter()
        .map(|unit| unit.settle(verified, &mut run.writer, &mut run.memo, &run.run))
        .collect();
    let results_bytes = fastgate_cache::maintenance::results_bytes(run.home, run.project);
    run.resources.store.set_results_bytes(
        results_bytes
            .as_ref()
            .copied()
            .unwrap_or(fastgate_passes::PROJECT_CAP_BYTES),
    );
    let published = run.writer.publish();
    for (unit, mut note) in notes {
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
        cache.batch.notes.push(shadow::named_note(
            &unit,
            note.tree,
            note.comparison,
            &note.why,
            redactor,
        ));
    }
}
