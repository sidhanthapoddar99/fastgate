//! Binds pre-existing output names to the exact rebuilt unit that wrote new bytes.

use super::Before;
use super::compiler::{
    Calls, Compiled, Epoch, unique_fingerprint_rebuild, unique_rebuild, unique_sidecar_rebuild,
};
use super::snapshot::fingerprint_identity;
use fastgate_answer::{Kind, Root, Stamp};
use fastgate_lint::{CargoInventory, UnitRecord};
use fastgate_observe::{
    CargoArtifactVersion, CargoCompilerOverwrite, CargoFingerprintIdentity,
    CargoFingerprintReplacement, CargoFingerprintRewrite, CargoOutputReplacement,
};
use fastgate_walk::{CargoOverwriteEvidence, CargoReplacementEvidence};
use std::path::Path;

#[derive(Default)]
pub(in super::super) struct OutputProofs {
    pub replacements: Vec<CargoReplacementEvidence>,
    pub overwrites: Vec<CargoOverwriteEvidence>,
}

impl OutputProofs {
    pub(in super::super) fn of(before: Option<&Before>, recorded: Option<&UnitRecord>) -> Self {
        before
            .zip(recorded)
            .and_then(|(before, recorded)| Self::recorded(before, recorded))
            .unwrap_or_default()
    }

    fn recorded(before: &Before, recorded: &UnitRecord) -> Option<Self> {
        let inventory = recorded.cargo.as_ref()?;
        let log = recorded.check.log.recorded()?;
        if inventory.target_dir != before.root || before.snapshot.verify_namespace().is_err() {
            return None;
        }
        let target = Root::pin(&before.root).ok()?;
        let calls = Calls::of(log);
        let proof = OutputCheck {
            before,
            target: &target,
            inventory,
            calls: &calls,
        };
        let replacements = log
            .cargo_output_replacements()
            .iter()
            .filter_map(|witness| proof.rename(witness))
            .collect();
        let overwrites = log
            .cargo_compiler_overwrites()
            .iter()
            .filter_map(|witness| proof.compiler_overwrite(witness))
            .chain(
                log.cargo_fingerprints()
                    .iter()
                    .filter_map(|witness| proof.cargo_overwrite(witness)),
            )
            .collect();
        before.snapshot.verify_namespace().ok()?;
        Some(Self {
            replacements,
            overwrites,
        })
    }
}

struct OutputCheck<'a> {
    before: &'a Before,
    target: &'a Root,
    inventory: &'a CargoInventory,
    calls: &'a Calls<'a>,
}

impl OutputCheck<'_> {
    fn rename(&self, witness: &CargoOutputReplacement) -> Option<CargoReplacementEvidence> {
        let name = witness.destination();
        let owner = unique_rebuild(self.inventory, name)?;
        let compiled = Compiled::prove(owner, self.inventory, self.calls, self.target).ok()?;
        let (previous, retired, version) = self.versions(name)?;
        if compiled.epoch != Epoch::of(&witness.compiler())
            || previous == version.identity()
            || !witness.matches_retired_version(version)
        {
            return None;
        }
        Some(CargoReplacementEvidence {
            source: witness.source().to_owned(),
            destination: name.to_owned(),
            directory_created: witness.mkdir(),
            created: witness.source_open(),
            unlinked: witness.unlink(),
            renamed: witness.rename(),
            directory_removed: witness.rmdir(),
            retired,
            calls: witness.calls().to_vec(),
        })
    }

    fn compiler_overwrite(
        &self,
        witness: &CargoCompilerOverwrite,
    ) -> Option<CargoOverwriteEvidence> {
        let name = witness.path();
        let owner = unique_sidecar_rebuild(self.inventory, name)?;
        let compiled = Compiled::prove(owner, self.inventory, self.calls, self.target).ok()?;
        let (previous, retired, version) = self.versions(name)?;
        if compiled.epoch != Epoch::of(&witness.compiler())
            || !compiled.sidecars.contains(name)
            || previous != witness.before()
            || !witness.matches_retired(version)
        {
            return None;
        }
        Some(CargoOverwriteEvidence {
            path: name.to_owned(),
            opened: witness.opened(),
            unlinked: None,
            retired,
            calls: witness.calls().to_vec(),
        })
    }

    fn cargo_overwrite(&self, witness: &CargoFingerprintRewrite) -> Option<CargoOverwriteEvidence> {
        let calls = witness.overwrite_calls()?;
        let name = witness.path();
        let owner = unique_fingerprint_rebuild(self.inventory, name)?;
        Compiled::prove(owner, self.inventory, self.calls, self.target).ok()?;
        let (opened, unlinked) = match witness.replacement() {
            CargoFingerprintReplacement::Truncate { open } => (open, None),
            CargoFingerprintReplacement::UnlinkRecreate { unlink, open } => (open, Some(unlink)),
            CargoFingerprintReplacement::Rename { .. } => return None,
        };
        let (previous, retired, version) = self.versions(name)?;
        if previous != witness.before() || !witness.matches_retired(version) {
            return None;
        }
        Some(CargoOverwriteEvidence {
            path: name.to_owned(),
            opened,
            unlinked,
            retired,
            calls: calls.to_vec(),
        })
    }

    fn versions(
        &self,
        path: &Path,
    ) -> Option<(CargoFingerprintIdentity, Stamp, CargoArtifactVersion)> {
        let relative = path.strip_prefix(&self.before.root).ok()?;
        let before = self.before.snapshot.stamp(relative)?;
        let retired = self.target.stat(relative).ok()?;
        let identity = fingerprint_identity(retired)?;
        if retired.kind() != Kind::File || retired == before {
            return None;
        }
        let version = CargoArtifactVersion::new(
            identity,
            retired.size(),
            retired.modified(),
            retired.changed(),
            retired.mode(),
            retired.uid(),
            retired.gid(),
        );
        Some((fingerprint_identity(before)?, retired, version))
    }
}
