//! The exact old fingerprints superseded by successful verified builds.

use super::Before;
use super::compiler::{Calls, Compiled};
use super::snapshot::fingerprint_identity;
use fastgate_answer::{Root, Stamp};
use fastgate_lint::UnitRecord;
use fastgate_observe::{
    CargoArtifactVersion, CargoFingerprintReplacement, CargoFingerprintRewrite,
};
use fastgate_walk::Walked;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Default)]
pub(in super::super) struct Rewrites {
    files: BTreeMap<PathBuf, Stamp>,
    pub opens: std::collections::BTreeSet<(u64, u32)>,
}

impl Rewrites {
    pub(in super::super) fn len(&self) -> usize {
        self.files.len()
    }

    pub(in super::super) fn of(before: Option<&Before>, recorded: Option<&UnitRecord>) -> Self {
        before
            .zip(recorded)
            .and_then(|(before, recorded)| Self::recorded(before, recorded))
            .unwrap_or_default()
    }

    fn recorded(before: &Before, recorded: &UnitRecord) -> Option<Self> {
        let inventory = recorded.cargo.as_ref()?;
        if inventory.target_dir != before.root || before.snapshot.verify_namespace().is_err() {
            return None;
        }
        let log = recorded.check.log.recorded()?;
        let root = Root::pin(&inventory.target_dir).ok()?;
        let mut checked = Self::default();
        if log.cargo_fingerprints().is_empty() {
            return Some(checked);
        }
        let calls = Calls::of(log);
        let compiled: Vec<_> = inventory
            .artifacts
            .iter()
            .filter_map(|artifact| Compiled::prove(artifact, inventory, &calls, &root).ok())
            .collect();
        for rewrite in log.cargo_fingerprints() {
            if rewrite.overwrite_calls().is_none() {
                checked.add(before, &root, &compiled, rewrite);
            }
        }
        before.snapshot.verify_namespace().ok()?;
        Some(checked)
    }

    fn add(
        &mut self,
        before: &Before,
        root: &Root,
        compiled: &[Compiled],
        rewrite: &CargoFingerprintRewrite,
    ) {
        let mut owners = compiled.iter().filter(|compiled| {
            if rewrite.is_invoked_timestamp() {
                compiled.layout.owns_timestamp(rewrite.path())
            } else {
                compiled.layout.owns_fingerprint(rewrite.path())
            }
        });
        let Some(owner) = owners.next() else { return };
        let replacement = replacement_order(rewrite);
        let ordered = if rewrite.is_invoked_timestamp() {
            replacement < owner.epoch.started()
        } else {
            owner.last_output < replacement
        };
        if owners.next().is_some() || !ordered {
            return;
        }
        let Ok(relative) = rewrite.path().strip_prefix(&before.root) else {
            return;
        };
        let Some(previous_stamp) = before.snapshot.stamp(relative) else {
            return;
        };
        let Ok(retired) = root.stat(relative) else {
            return;
        };
        let Some(identity) = fingerprint_identity(retired) else {
            return;
        };
        let retired_version = CargoArtifactVersion::new(
            identity,
            retired.size(),
            retired.modified(),
            retired.changed(),
            retired.mode(),
            retired.uid(),
            retired.gid(),
        );
        if fingerprint_identity(previous_stamp) != Some(rewrite.before())
            || previous_stamp == retired
            || !rewrite.matches_retired(retired_version)
        {
            return;
        }
        self.files.insert(rewrite.path().to_owned(), retired);
        self.opens.extend(
            rewrite
                .old_reads()
                .iter()
                .chain(rewrite.new_reads())
                .chain(rewrite.truncating_opens())
                .copied(),
        );
    }

    pub(in super::super) fn bind(&self, walked: &mut Walked) {
        for (path, stamp) in &self.files {
            walked.bind_proved_cargo_artifact(path, *stamp);
        }
    }
}

fn replacement_order(rewrite: &CargoFingerprintRewrite) -> u64 {
    match rewrite.replacement() {
        CargoFingerprintReplacement::Truncate { open: (order, _) }
        | CargoFingerprintReplacement::UnlinkRecreate {
            open: (order, _), ..
        }
        | CargoFingerprintReplacement::Rename {
            rename: (order, _), ..
        } => order,
    }
}
