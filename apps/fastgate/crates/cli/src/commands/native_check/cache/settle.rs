//! Publish only after the worker retires, checking each shared input once.

use super::{Pending, Proof, cache_name, target};
use crate::frame::spec::Failure;
use fastgate_cache::{
    declared::CheckStamps,
    ordinary::{NativeEvidence, Results},
};
use fastgate_config::Loaded;
use fastgate_diag::{Diagnostic, codes::home};
use fastgate_git::Repo;
use fastgate_home::Home;
use fastgate_lint::run::CacheWatch;
use std::collections::BTreeMap;

pub(in super::super) fn finish(
    records: Vec<Pending>,
    loaded: &Loaded,
    repo: &Repo,
    watches: &BTreeMap<String, CacheWatch>,
) -> Result<Vec<Diagnostic>, Failure> {
    if records.is_empty() {
        return Ok(Vec::new());
    }
    let project = crate::runview::project_id_with(loaded, || Ok(repo.common_dir()?))?;
    let home = Home::open(&fastgate_home::locate()?)?;
    let store = Results::open(&home, &project);
    let stamps = CheckStamps::new(&loaded.root);
    let mut warnings = Vec::new();
    for record in records {
        let proof = match &record {
            Pending::Hit(proof) | Pending::Pass { proof, .. } | Pending::Disable(proof) => proof,
        };
        let verified = stamps
            .as_ref()
            .is_ok_and(|stamps| verify(loaded, stamps, watches, proof));
        if let Pending::Hit(_) = &record {
            if !verified
                || !store.as_ref().is_ok_and(|store| {
                    store.native_enabled_at(&target(cache_name(loaded, &proof.unit)), &proof.reset)
                })
            {
                return Err(super::super::probe::drift(
                    "a cached typecheck could no longer be verified at publication",
                ));
            }
        } else if !verified {
            warnings.push(Diagnostic::warning(
                &home::HOME_IO,
                "the typecheck cache inputs changed before publication",
            ));
        } else if let Err(why) = settle(store.as_ref().ok(), loaded, record) {
            warnings.push(Diagnostic::warning(&home::HOME_IO, why));
        }
    }
    Ok(warnings)
}

fn verify(
    loaded: &Loaded,
    stamps: &CheckStamps,
    watches: &BTreeMap<String, CacheWatch>,
    proof: &Proof,
) -> bool {
    loaded
        .config
        .checks
        .get(&proof.unit)
        .zip(watches.get(&proof.unit))
        .is_some_and(|(check, watch)| {
            fastgate_lint::run::cache_launch(&check.unit, &loaded.root, &watch.configs, None)
                .is_ok_and(|launch| launch == proof.launch)
                && stamps.verify(&proof.inputs)
        })
}

fn settle(store: Option<&Results>, loaded: &Loaded, record: Pending) -> Result<(), String> {
    match record {
        Pending::Hit(_) => Ok(()),
        Pending::Disable(proof) => store
            .and_then(|store| {
                store
                    .disable_native(&target(cache_name(loaded, &proof.unit)), &proof.reset)
                    .ok()
            })
            .ok_or_else(|| {
                format!(
                    "sampled typecheck {} disagreed but reuse could not be disabled",
                    proof.unit
                )
            }),
        Pending::Pass {
            proof,
            selector,
            origin,
            coverage,
        } => store
            .ok_or_else(|| {
                format!(
                    "typecheck {}: the results cache could not be opened",
                    proof.unit
                )
            })?
            .remember_native(
                &loaded.root,
                &target(cache_name(loaded, &proof.unit)),
                &selector,
                &origin,
                proof.inputs,
                NativeEvidence {
                    coverage,
                    reset: proof.reset,
                },
            )
            .map_err(|why| format!("typecheck {}: {}", proof.unit, why.0)),
    }
}
