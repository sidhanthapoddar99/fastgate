//! Expands consumed Cargo artifacts into the paths in their verified dep-info.

use crate::live::{Ending, Live, Spot};
use crate::walked::Collect;
use crate::{Refusal, questions};
use fastgate_answer::{Kind, LastLink, Stamp};
use fastgate_observe::{RustcDepInfo, rustc_dep_info_file};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

const NO_ARTIFACT_PROOF: &str = "scratch artifact without input proof";

/// The adapter associates a reused artifact with its dep-info and stamps both before launching.
/// It attests that the sidecar actually belongs to this artifact and names its file inputs.
#[derive(Clone, Debug)]
pub struct ArtifactProof {
    pub stamp: Stamp,
    pub dep_info: PathBuf,
    pub dep_info_stamp: Stamp,
}

/// The Cargo adapter's pre-launch artifact evidence for this run.
pub struct CargoScratch<'a> {
    pub workspace: &'a Path,
    pub artifacts: &'a BTreeMap<PathBuf, ArtifactProof>,
}

pub(crate) fn expand(
    live: &mut Live,
    collect: &mut Collect<'_>,
    cargo: Option<CargoScratch<'_>>,
) -> Result<(), Refusal> {
    for path in collect.scratch_inputs() {
        let Some((artifact, stamp)) = regular(live, &path)? else {
            collect.uncredited_scratch(&path);
            continue;
        };
        let inputs = match &cargo {
            Some(cargo) => proved_inputs(live, collect, cargo, &path, stamp)?,
            None => None,
        };
        if let Some(inputs) = inputs {
            recover_inputs(live, collect, &path, inputs)?;
        } else if cargo.is_some() {
            collect.uncredited_scratch(&path);
        } else {
            collect.bind_checkout(NO_ARTIFACT_PROOF);
            questions::input(live, collect, &artifact.path)?;
        }
    }
    Ok(())
}

fn recover_inputs(
    live: &mut Live,
    collect: &mut Collect<'_>,
    artifact: &Path,
    inputs: RustcDepInfo,
) -> Result<(), Refusal> {
    // Keep the file questions even when the adapter has no proof of the values used by the build.
    if !inputs.names.is_empty() {
        collect.uncredited_scratch(artifact);
    }
    for input in inputs.paths {
        let resolved = questions::input(live, collect, &input)?;
        let label = collect.roots().label(&resolved)?;
        if collect.stamp(&label).is_none() || collect.roots().in_artifacts(&resolved) {
            // Absence records a lookup but does not establish the bytes used by the build.
            // A generated input has its own producer, which this sidecar cannot prove.
            collect.uncredited_scratch(artifact);
        }
    }
    Ok(())
}

fn proved_inputs(
    live: &mut Live,
    collect: &mut Collect<'_>,
    cargo: &CargoScratch<'_>,
    path: &Path,
    stamp: Stamp,
) -> Result<Option<RustcDepInfo>, Refusal> {
    let Some(proof) = cargo
        .artifacts
        .get(path)
        .filter(|proof| proof.stamp == stamp)
    else {
        return Ok(None);
    };
    if !collect.roots().in_artifacts(&proof.dep_info) || !cargo.workspace.is_absolute() {
        return Ok(None);
    }
    let Some((sidecar, stamp)) = regular(live, &proof.dep_info)? else {
        return Ok(None);
    };
    if stamp != proof.dep_info_stamp {
        return Ok(None);
    }
    let inputs = live.inspect(&sidecar, stamp, false, |file| {
        rustc_dep_info_file(file, cargo.workspace)
    })?;
    match inputs {
        Ok(inputs) => {
            // Bind the witness bytes too; credit then requires their before-run memo entry.
            questions::input(live, collect, &sidecar.path)?;
            Ok(Some(inputs))
        }
        Err(_) => Ok(None),
    }
}

fn regular(live: &mut Live, path: &Path) -> Result<Option<(Spot, Stamp)>, Refusal> {
    let trail = live.resolve(path, LastLink::Stop)?;
    match trail.end {
        Ending::Found { spot, stamp } if spot.path == path && stamp.kind() == Kind::File => {
            Ok(Some((spot, stamp)))
        }
        _ => Ok(None),
    }
}
