//! Check the retired verdict, its exact trace, and the privacy of resolved names.

use super::Prepared;
use crate::commands::run::machine::jobs::{Driver, Recipe, cache::report, reports::Packet};
use fastgate_config::RunKind;
use fastgate_tree::Counts;
use fastgate_walk::{Certified, Refusal, Walked};

pub(super) fn disagreed(packet: &Packet) -> bool {
    packet.exit == 1
        || packet.worker.document["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|diagnostic| diagnostic["code"] == fastgate_diag::codes::run::FLAKY_CASE.id)
}

fn private_walk(
    driver: &Driver<'_, '_, '_>,
    logs: &[fastgate_observe::QuestionLog],
    prepared: &Prepared,
) -> Result<Walked, Refusal> {
    let redactor =
        fastgate_run::session::run_redactor(&driver.work.loaded.config, driver.work.filter);
    let private = |value: &str| redactor.apply(value) != value;
    match fastgate_walk::walk(logs, &prepared.roots, Certified::default()) {
        Ok(walk) if walk.has_private_names(private) => Err(Refusal::PrivateValue),
        Err(why) if private(&why.to_string()) => Err(Refusal::PrivateValue),
        other => other,
    }
}

pub(super) struct Fresh {
    pub(super) walk: Result<fastgate_walk::Walked, fastgate_walk::Refusal>,
    pub(super) counts: Option<Counts>,
}

pub(super) fn evidence_for(
    driver: &Driver<'_, '_, '_>,
    target: &str,
    run: &str,
    packet: &Packet,
    evidence: Option<&crate::frame::worker::TreeEvidence>,
    prepared: &Prepared,
) -> Result<Fresh, String> {
    if !complete(packet) {
        return Err("the test did not complete the whole selection".into());
    }
    if !driver
        .work
        .matches
        .and_then(|args| crate::selection::load(args).ok())
        .is_some_and(|loaded| Recipe::new(&loaded, &driver.queue.limits) == driver.recipe)
    {
        return Err("the run settings changed during the command".into());
    }
    let evidence = evidence.ok_or("the target supplied no complete narrow recording")?;
    if evidence.identity.run_id != run
        || evidence.identity.target != target
        || evidence.identity.lane != "whole"
    {
        return Err("the narrow recording names a different test job".into());
    }
    let logs = evidence.logs.as_ref().map_err(Clone::clone)?;
    prepared.verify_launches(logs)?;
    let counts = if packet.exit == 0 {
        Some(pass_counts(driver, target, packet)?)
    } else {
        None
    };
    Ok(Fresh {
        walk: private_walk(driver, logs, prepared),
        counts,
    })
}

fn complete(packet: &Packet) -> bool {
    let doc = &packet.worker.document;
    match packet.exit {
        0 => doc["stopped"].is_null(),
        1 => {
            let stop = &doc["stopped"];
            let exhausted = stop.is_null()
                || ["not_run", "untouched_targets"]
                    .iter()
                    .all(|key| stop[*key].as_array().is_some_and(Vec::is_empty));
            exhausted
                && doc["targets"][0]["status"] == "failed"
                && doc["cases"]["failed"]
                    .as_u64()
                    .is_some_and(|count| count > 0)
                && doc["cases"]["not_run"] == 0
                && doc["cases"]["unjudged"] == 0
        }
        _ => false,
    }
}

fn pass_counts(
    driver: &Driver<'_, '_, '_>,
    target: &str,
    packet: &Packet,
) -> Result<Counts, String> {
    if matches!(
        &driver.work.loaded.config.runs[target].kind,
        RunKind::Command { junit: true, .. }
    ) {
        report::junit(&driver.work.loaded.root, target, None, packet)?;
    }
    let cases = &packet.worker.document["cases"];
    let passed = cases["passed"]
        .as_u64()
        .filter(|&n| n > 0)
        .ok_or("the worker reported no passing cases")?;
    let skipped = cases["skipped"]
        .as_u64()
        .ok_or("the worker reported no skipped case count")?;
    Ok(Counts {
        passed,
        skipped,
        ..Counts::default()
    })
}
