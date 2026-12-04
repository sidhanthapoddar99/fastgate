//! Check the retired verdict, its exact trace, and the privacy of resolved names.

use super::recipe::{Prepared, stable_facts};
use crate::commands::run::machine::jobs::{Driver, Recipe, cache::report, reports::Packet};
use fastgate_config::RunKind;
use fastgate_home::Home;
use fastgate_run::process::redact::Redactor;
use fastgate_run::process::stable_temp::{Output, OutputKind, StableTemp};
use fastgate_tree::{Counts, Facts};
use fastgate_walk::{Certified, Refusal, ScratchOutputKind, Walked};
use std::path::Path;

pub(super) fn disagreed(packet: &Packet) -> bool {
    packet.exit == 1
        || packet.worker.document["diagnostics"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|diagnostic| diagnostic["code"] == fastgate_diag::codes::run::FLAKY_CASE.id)
}

fn private_walk(
    redactor: &Redactor,
    logs: &[fastgate_observe::QuestionLog],
    prepared: &Prepared,
    inputs: &[std::path::PathBuf],
) -> Result<Walked, Refusal> {
    let private = |value: &str| redactor.apply(value) != value;
    let portable;
    let roots = if prepared.path_independent {
        portable = prepared.roots.clone().with_scratch(&prepared.temp)?;
        &portable
    } else {
        &prepared.roots
    };
    match fastgate_walk::walk_with_inputs(logs, roots, Certified::default(), inputs) {
        Ok(walk) if walk.has_private_names(private) => Err(Refusal::PrivateValue),
        Err(why) if private(&why.to_string()) => Err(Refusal::PrivateValue),
        other => other,
    }
}

pub(super) struct Fresh {
    pub(super) walk: Result<fastgate_walk::Walked, fastgate_walk::Refusal>,
    pub(super) counts: Option<Counts>,
    pub(super) facts: Facts,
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
    if !recipe_unchanged(driver) {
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
    let counts = if packet.exit == 0 {
        Some(pass_counts(driver, target, packet)?)
    } else {
        None
    };
    verified_walk(driver, logs, prepared, counts, &[])
}

pub(super) fn verified_walk(
    driver: &Driver<'_, '_, '_>,
    logs: &[fastgate_observe::QuestionLog],
    prepared: &Prepared,
    counts: Option<Counts>,
    inputs: &[std::path::PathBuf],
) -> Result<Fresh, String> {
    let redactor =
        fastgate_run::session::run_redactor(&driver.work.loaded.config, driver.work.filter);
    verified_walk_for(driver.home, &redactor, logs, prepared, counts, inputs)
}

pub(super) fn verified_walk_for(
    home: &Home,
    redactor: &Redactor,
    logs: &[fastgate_observe::QuestionLog],
    prepared: &Prepared,
    counts: Option<Counts>,
    inputs: &[std::path::PathBuf],
) -> Result<Fresh, String> {
    prepared.verify_launches(logs)?;
    let identity = logs[0]
        .stable_scratch_identity()
        .ok_or("stable TMPDIR has no launch identity")?;
    let walk = private_walk(redactor, logs, prepared, inputs);
    if let Ok(walked) = &walk {
        empty_scratch(home, &prepared.scratch_key, walked, identity)?;
    }
    Ok(Fresh {
        walk,
        counts,
        facts: stable_facts(prepared.path_independent, Some(identity))?,
    })
}

pub(super) fn recipe_unchanged(driver: &Driver<'_, '_, '_>) -> bool {
    driver
        .work
        .matches
        .and_then(|args| crate::selection::load(args).ok())
        .is_some_and(|loaded| Recipe::new(&loaded, &driver.queue.limits) == driver.recipe)
}

fn empty_scratch(
    home: &Home,
    target: &str,
    walked: &Walked,
    identity: (u64, u64),
) -> Result<(), String> {
    let actual = walked
        .stable_scratch_identity()
        .ok_or("stable TMPDIR has no retired identity")?;
    if (
        rustix::fs::makedev(actual.device.0, actual.device.1),
        actual.inode,
    ) != identity
    {
        return Err("the stable TMPDIR changed before the retired walk".into());
    }
    let outputs = walked
        .stable_scratch_outputs()
        .ok_or("stable TMPDIR has no bounded output proof")?;
    let outputs = outputs
        .iter()
        .map(|output| Output {
            path: &output.path,
            kind: match &output.kind {
                ScratchOutputKind::File => OutputKind::File,
                ScratchOutputKind::Directory => OutputKind::Directory,
                ScratchOutputKind::Symlink(path) => OutputKind::Symlink(Path::new(path)),
            },
        })
        .collect::<Vec<_>>();
    StableTemp::clean_owned(home.root(), walked.checkout(), target, identity, &outputs)
        .map_err(|why| format!("stable TMPDIR could not be emptied after retirement: {why}"))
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

/// A retired green verdict can disprove a sample even when its optional trace was refused.
pub(super) fn verified_green_counts(
    driver: &Driver<'_, '_, '_>,
    target: &str,
    packet: &Packet,
) -> Option<Counts> {
    if packet.exit != 0 || !complete(packet) || !recipe_unchanged(driver) {
        return None;
    }
    pass_counts(driver, target, packet).ok()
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
