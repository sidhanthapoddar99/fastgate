//! Use ordinary Cargo and inventory builds while bounding the optional proof.

use super::{
    super::{Build, PreparedRun, ProvedProduct, execute, finish_recording, with_setup},
    Discovery,
    budget::Budget,
    list,
};
use crate::folder::Folder;
use crate::nextest::fork::wire;
use fastgate_process::process::capture::CaseGroups;
use nextest_runner::ReportUuid;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

/// A failure of the optional proof after Cargo begins leaves the same live inventory runnable.
pub(in crate::nextest::fork::native) fn attempt(
    folder: &Folder,
    request: &wire::Request,
    groups: CaseGroups,
    recording: &wire::RecordCases,
    run_id: ReportUuid,
    outer: Instant,
) -> Result<Result<wire::Reply, String>, String> {
    let group = groups
        .recorder()
        .ok_or("the optional recorder has no memory cgroup")?
        .clone();
    let _pressure = group
        .watch_pressure()
        .map_err(|why| format!("could not watch Rust recorder memory pressure: {why}"))?;
    let (plain, extension) = windows(recording.verdict_timeout, outer)
        .ok_or("the ordinary Rust execution and recording windows do not fit")?;
    let result = complete(folder, request, groups, recording, run_id, plain, extension);
    Ok(result.map(|reply| finish_recording(reply, &group)))
}

fn complete(
    folder: &Folder,
    request: &wire::Request,
    groups: CaseGroups,
    recording: &wire::RecordCases,
    run_id: ReportUuid,
    plain: Instant,
    extension: Duration,
) -> Result<wire::Reply, String> {
    let (metadata, metadata_retired) = request.cargo.retired_metadata(&groups, plain)?;
    let metadata = String::from_utf8(metadata).map_err(|why| why.to_string())?;
    with_setup(folder, request, &metadata, run_id, |setup| {
        let policy_spent = setup.runtime_policy_spent.min(extension);
        let (binaries, build_retired) = match request
            .cargo
            .retired_binaries(&groups, plain + policy_spent)
        {
            Ok(built) => built,
            Err(reply) => return Ok(reply),
        };
        let build = Build::from_messages(binaries, &setup)?;
        let optional_start = Instant::now();
        let cutoff = optional_start
            .checked_add(extension - policy_spent)
            .ok_or("Rust proof deadline overflowed")?;
        let proof = (metadata_retired && build_retired && setup.runtime_policy.is_some())
            .then(|| {
                Discovery::snapshot(
                    recording.root.clone(),
                    &metadata,
                    build.paths(),
                    fastgate_observe::probe::deadline(Some(cutoff)),
                )
            })
            .flatten();
        let snapshot_spent = (policy_spent + optional_start.elapsed()).min(extension);
        let listing_deadline = plain + snapshot_spent;
        let deadline = if proof.is_some() {
            plain + extension
        } else {
            listing_deadline
        };
        let mut run = PreparedRun::new(folder, request, groups, deadline)?;
        let discovery = Arc::new(Budget::new(plain, extension, snapshot_spent, 1));
        let (cases, product, listing_finish) = list(
            build,
            &setup,
            &run.managed,
            run.listing_width,
            proof,
            cutoff,
            listing_deadline,
            &discovery,
        )?;
        let finalize_started = Instant::now();
        let mut proof = product.and_then(|product| {
            ProvedProduct::new(&setup, &cases, Arc::new(product), recording, cutoff).ok()
        });
        let shared =
            (discovery.elapsed() + listing_finish + finalize_started.elapsed()).min(extension);
        if let Some(proof) = &mut proof {
            proof.runtime_budget = Some(Budget::new(plain, extension, shared, request.width));
        } else {
            run.deadline = plain + shared;
            run.managed = run.managed.with_deadline(run.deadline);
        }
        execute(&run, setup, cases, proof)
    })
}

fn windows(timeout: Duration, outer: Instant) -> Option<(Instant, Duration)> {
    let extension = (timeout / 10).min(Duration::from_secs(10));
    let plain = outer
        .checked_sub(fastgate_process::process::capture::GRACE)?
        .checked_sub(extension)?;
    Some((plain, extension))
}
