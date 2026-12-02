//! Publish only after the worker retires and its input stability checks pass.

use super::{Pending, elapsed, launch_matches, target};
use crate::frame::spec::Failure;
use fast_gate_cache::ordinary::Results;
use fast_gate_config::Loaded;
use fast_gate_diag::{Diagnostic, codes::home};
use fast_gate_git::Repo;
use fast_gate_home::{Home, Store};
use fast_gate_observe::ordinary::{InputStamp, inputs_match};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub(in super::super) fn finish(
    records: Vec<Pending>,
    loaded: &Loaded,
    repo: &Repo,
) -> Result<Vec<Diagnostic>, Failure> {
    if records.is_empty() {
        return Ok(Vec::new());
    }
    let project = crate::runview::project_id_with(loaded, || Ok(repo.common_dir()?))?;
    let home = Home::open(&fast_gate_home::locate()?)?;
    let store = Results::open(&home, &project);
    let mut warnings = Vec::new();
    let mut measurements = Vec::new();
    for record in &records {
        if let Pending::Hit {
            unit,
            lookup_ms,
            launch,
            inputs,
        } = record
        {
            let started = Instant::now();
            let enabled = store
                .as_ref()
                .is_ok_and(|store| store.enabled(&target(unit)));
            let current = loaded.config.checks.get(unit).is_some_and(|check| {
                launch_matches(&check.unit, &loaded.root, launch) && recheck(&loaded.root, inputs)
            });
            if !enabled || !current {
                return Err(super::super::probe::drift(
                    "a cached native unit could no longer be verified at publication",
                ));
            }
            measurements.push((
                unit.as_str(),
                Some(lookup_ms.saturating_add(elapsed(started))),
            ));
        } else if let Pending::Bypassed(unit) = record {
            measurements.push((unit.as_str(), None));
        }
    }
    if !measurements.is_empty()
        && let Err(why) = Store::open(&home).and_then(|mut store| {
            fast_gate_timings::record_native_lookups(
                &mut store,
                project.as_str(),
                &loaded.root.to_string_lossy(),
                measurements,
            )
        })
    {
        warnings.push(
            Diagnostic::warning(why.code, why.cause).note("native lookup timings were not saved"),
        );
    }
    for record in records {
        if let Err(why) = settle(store.as_ref().ok(), &loaded.root, record) {
            warnings.push(Diagnostic::warning(&home::HOME_IO, why));
        }
    }
    Ok(warnings)
}

fn settle(store: Option<&Results>, root: &Path, record: Pending) -> Result<(), &'static str> {
    match record {
        Pending::Hit { .. } | Pending::Bypassed(_) => Ok(()),
        Pending::Disable { target, inputs } => {
            if !recheck(root, &inputs) {
                return Err("the sampled verdict could not be compared after its inputs changed");
            }
            store
                .and_then(|store| store.disable(&target).ok())
                .ok_or("a sampled native verdict disagreed but reuse could not be disabled")
        }
        Pending::Pass {
            target,
            selector,
            origin,
            inputs,
            coverage,
        } => {
            if !recheck(root, &inputs) {
                return Err(
                    "the native pass was not saved because its declared inputs no longer matched",
                );
            }
            store
                .and_then(|store| {
                    store
                        .remember_native(root, &target, &selector, &origin, inputs, coverage)
                        .ok()
                })
                .ok_or("the native pass could not be saved")
        }
    }
}

fn recheck(root: &Path, inputs: &[InputStamp]) -> bool {
    let root = PathBuf::from(root);
    let inputs = inputs.to_owned();
    let until = Instant::now() + Duration::from_secs(2);
    fast_gate_observe::probe::within(until, move || inputs_match(&root, &inputs, until))
        .unwrap_or(false)
}
