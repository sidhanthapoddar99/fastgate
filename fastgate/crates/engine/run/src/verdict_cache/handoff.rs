//! Coordinator-to-worker handoff of pre-run `before` snapshots and the shared checkout look inside
//! one run.
//!
//! Each target entry is authenticated with an HMAC-SHA256 digest (using the store's private
//! `case-key`) over its target name, effective environment, action, settings, steps, and config
//! paths, so no raw environment values are written to disk. Because the coordinator's look was
//! taken earlier than the worker's start, any edit between coordinator snapshot and worker end
//! is caught by `Listing::after` against the handed-off `Files` look and stores no pass.

mod sealed;
pub use sealed::SealedFile;

use super::decide::{Decided, Looked};
use super::key::{Built, action, effective_environment, settings};
use super::snapshot::{Snapshot, until};
use super::tools::{ManagerCheck, env_digest, is_manager_which, manager_answer_digest};
use super::{CheckoutIdentity, Pending, Run, around, boundary};
use fastgate_base::bounded_io::{BoundedWriter, ByteCounter};
use fastgate_base::fs::file::FileId;
use fastgate_cache::{
    declared::RunInputsHandoff,
    files::Files,
    ordinary::{Attempt, AttemptHandoff, VerdictKey, VerdictNote, VerdictPass, ignored},
    outputs::{Outputs, OutputsHandoff},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

const WIRE_MAGIC: &[u8] = b"fgbh2";

type MatchedHandoff<'h> = (
    String,
    Vec<(OsString, OsString)>,
    BTreeMap<String, String>,
    &'h TargetHandoff,
);

/// Serializable bundle of one coordinator's checkout look and its missed/sampled targets'
/// `before`-snapshots, ready to hand to wave-0 workers.
#[derive(Clone)]
pub struct BeforeHandoff {
    files_bin: Vec<u8>,
    /// Shared unscoped full-checkout widened look (`""`), encoded once for all targets that use it.
    checkout_wide_bin: Vec<u8>,
    bundle: TargetBundle,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetBundle {
    root: PathBuf,
    prefix: String,
    common_git_dir: PathBuf,
    checkout_id: CheckoutIdentityDto,
    exclude: fastgate_workspace::config::FastIgnore,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    manager_checks: Vec<ManagerCheck>,
    entries: Vec<TargetHandoff>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileIdDto {
    device: u64,
    inode: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckoutIdentityDto {
    root: FileIdDto,
    dot_git: FileIdDto,
    common_git: FileIdDto,
}

impl From<CheckoutIdentity> for CheckoutIdentityDto {
    fn from(id: CheckoutIdentity) -> Self {
        let pair = |f: FileId| FileIdDto {
            device: f.device,
            inode: f.inode,
        };
        Self {
            root: pair(id.root),
            dot_git: pair(id.dot_git),
            common_git: pair(id.common_git),
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct TargetHandoff {
    target: String,
    key_digest: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    computed: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    test_files: Option<Vec<String>>,
    inputs: RunInputsHandoff,
    facts: Vec<(String, String)>,
    outputs: OutputsHandoff,
    attempt: AttemptHandoff,
    key: VerdictKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grouped: Option<VerdictKey>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    more: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    missed: bool,
    matched: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    moved: Vec<VerdictKey>,
    failed: VerdictKey,
    looked: SystemTime,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    sampled: Option<VerdictPass>,
    note: VerdictNote,
    /// The note's baseline of the ignored files at the last pass, which the note never writes out
    /// because no report holds it. The worker that keeps the miss compares against it to name the
    /// ignored files that changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    ignored_pass: Option<ignored::Baseline>,
}

impl BeforeHandoff {
    /// Maximum encoded size for `.before-handoff.bin`, enforced before writing and before reading.
    pub const MAX_BYTES: usize = 64 << 20;

    /// Whether this bundle carries no target snapshots.
    pub fn is_empty(&self) -> bool {
        self.bundle.entries.is_empty()
    }

    /// Encodes the bundle as
    /// `[magic][u64 files_len][files_bin][u64 wide_len][checkout_wide_bin][json TargetBundle]`,
    /// returning `None` if it exceeds [`Self::MAX_BYTES`].
    pub fn to_bytes(&self) -> Option<Vec<u8>> {
        self.to_bytes_bounded(Self::MAX_BYTES)
    }

    /// Like [`Self::to_bytes`] with an explicit byte cap enforced incrementally while serializing
    /// so oversized bundles fail fast without allocating the full JSON buffer.
    pub fn to_bytes_bounded(&self, max_bytes: usize) -> Option<Vec<u8>> {
        let prefix_len = WIRE_MAGIC
            .len()
            .checked_add(16)?
            .checked_add(self.files_bin.len())?
            .checked_add(self.checkout_wide_bin.len())?;
        if prefix_len > max_bytes {
            return None;
        }
        let mut writer = BoundedWriter::new(max_bytes, prefix_len);
        writer.buf.extend_from_slice(WIRE_MAGIC);
        writer
            .buf
            .extend_from_slice(&(self.files_bin.len() as u64).to_le_bytes());
        writer.buf.extend_from_slice(&self.files_bin);
        writer
            .buf
            .extend_from_slice(&(self.checkout_wide_bin.len() as u64).to_le_bytes());
        writer.buf.extend_from_slice(&self.checkout_wide_bin);
        serde_json::to_writer(&mut writer, &self.bundle).ok()?;
        Some(writer.buf)
    }

    /// Decodes a bundle previously encoded by [`Self::to_bytes`].
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let rest = bytes.strip_prefix(WIRE_MAGIC)?;
        let (len_bytes, rest) = rest.split_at_checked(8)?;
        let files_len = usize::try_from(u64::from_le_bytes(len_bytes.try_into().ok()?)).ok()?;
        let (files_bin, rest) = rest.split_at_checked(files_len)?;
        let (wide_len_bytes, rest) = rest.split_at_checked(8)?;
        let wide_len = usize::try_from(u64::from_le_bytes(wide_len_bytes.try_into().ok()?)).ok()?;
        let (checkout_wide_bin, json) = rest.split_at_checked(wide_len)?;
        let bundle: TargetBundle = serde_json::from_slice(json).ok()?;
        Some(Self {
            files_bin: files_bin.to_vec(),
            checkout_wide_bin: checkout_wide_bin.to_vec(),
            bundle,
        })
    }
}

impl Run<'_> {
    /// Installs a coordinator's pre-run `before`-snapshot bundle to reuse on this worker's first
    /// lookup.
    pub fn with_before_handoff(&mut self, handoff: BeforeHandoff) {
        if !handoff.is_empty() {
            self.handoff = Some(handoff);
        }
    }

    /// Exports the coordinator's shared checkout look and pending (missed or sampled) targets'
    /// `before` snapshots for wave-0 workers. Returns `None` if nothing can be handed off safely
    /// or the bundle would exceed [`BeforeHandoff::MAX_BYTES`].
    pub fn before_handoff(&self) -> Option<BeforeHandoff> {
        self.before_handoff_for(|_| true)
    }

    /// Only encode entries for workers eligible to receive this handoff.
    pub fn before_handoff_for(&self, accepts: impl FnMut(&str) -> bool) -> Option<BeforeHandoff> {
        self.before_handoff_with_budget(BeforeHandoff::MAX_BYTES, accepts)
    }

    fn before_handoff_with_budget(
        &self,
        max_bytes: usize,
        mut accepts: impl FnMut(&str) -> bool,
    ) -> Option<BeforeHandoff> {
        if self.audit
            || self.shadow.is_some()
            || !self.checked.is_empty()
            || self.answers.has_unshareable_probe()
            || self.pending.is_empty()
        {
            return None;
        }
        let base_files = self.files.as_ref()?;
        let mut budget = max_bytes.checked_sub(WIRE_MAGIC.len().checked_add(16)?)?;
        let files_bin = base_files.export_handoff_bounded(budget)?;
        budget = budget.checked_sub(files_bin.len())?;

        let mut checkout_wide_bin: Option<Vec<u8>> = None;
        let mut entries = Vec::with_capacity(self.pending.len());
        for (target, pending) in &self.pending {
            if !accepts(target) || !Arc::ptr_eq(&pending.before.files, base_files) {
                continue;
            }
            // Never write raw Go environment facts (which may hold private GOPROXY credentials or
            // depend on parent go.work discovery) to the worker handoff file.
            if pending.before.facts().iter().any(|(k, _)| k == "go env") {
                continue;
            }
            let Some((_, note)) = self.decisions.get(target) else {
                continue;
            };
            let Some(key_digest) = self.handoff_digest(target, &pending.environment) else {
                continue;
            };
            let Some(inputs) = pending
                .before
                .inputs()
                .to_handoff(base_files, target, budget)
            else {
                continue;
            };
            if inputs.uses_checkout_wide() && checkout_wide_bin.is_none() {
                let wide = base_files.export_widened_bounded("", budget)?;
                budget = budget.checked_sub(wide.len())?;
                checkout_wide_bin = Some(wide);
            }
            let entry = TargetHandoff {
                target: target.clone(),
                key_digest,
                warning: pending.before.warning.clone(),
                computed: pending.before.computed.clone(),
                test_files: pending.before.test_files.clone(),
                inputs,
                facts: pending.before.facts().to_vec(),
                outputs: pending.before.outputs.to_handoff(),
                attempt: pending.attempt.to_handoff(),
                key: pending.key.clone(),
                grouped: pending.grouped.clone(),
                more: pending.more,
                missed: pending.missed,
                matched: pending.matched,
                moved: pending.moved.clone(),
                failed: pending.failed.clone(),
                looked: pending.looked,
                sampled: pending.sampled.clone(),
                note: note.clone(),
                ignored_pass: note.ignored_pass.clone(),
            };
            let mut counter = ByteCounter::new(budget);
            serde_json::to_writer(&mut counter, &entry).ok()?;
            budget = budget.checked_sub(counter.written)?;
            entries.push(entry);
        }
        if entries.is_empty() {
            return None;
        }
        let manager_checks = self.answers.export_manager_checks();
        if !manager_checks.is_empty() {
            let mut counter = ByteCounter::new(budget);
            serde_json::to_writer(&mut counter, &manager_checks).ok()?;
        }
        Some(BeforeHandoff {
            files_bin,
            checkout_wide_bin: checkout_wide_bin.unwrap_or_default(),
            bundle: TargetBundle {
                root: self.loaded.root.clone(),
                prefix: self.place.repo.prefix.clone(),
                common_git_dir: self.common_git_dir.clone(),
                checkout_id: self.checkout_id.into(),
                exclude: self.place.exclude.clone(),
                manager_checks,
                entries,
            },
        })
    }

    /// Applies the coordinator's `before`-snapshot handoff to `asked` when every target matches
    /// its HMAC digest and checkout identity, returning `true` when `asked` was fully satisfied.
    pub(super) fn try_apply_handoff(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
        decided: &mut Decided,
    ) -> bool {
        if self.audit
            || self.shadow.is_some()
            || !self.checked.is_empty()
            || self.files.is_some()
            || asked.is_empty()
        {
            return false;
        }
        let Some(handoff) = self.handoff.take() else {
            return false;
        };
        if !self.bundle_matches(&handoff.bundle) {
            return false;
        }
        let Some(matched) = self.match_handoff_entries(asked, &handoff.bundle.entries) else {
            return false;
        };
        if !self.verify_manager_checks(&matched, &handoff.bundle.manager_checks) {
            return false;
        }
        let Some(base_files) =
            Files::import_handoff(&handoff.files_bin, &self.place, &self.loaded.project)
        else {
            return false;
        };
        let base_files = Arc::new(base_files);
        let checkout_wide = if handoff.checkout_wide_bin.is_empty() {
            None
        } else {
            let Some(wide) = base_files.import_widened(
                "",
                &handoff.checkout_wide_bin,
                &self.place,
                &self.loaded.project,
            ) else {
                return false;
            };
            Some(wide)
        };
        let Some(built) = self.build_handoff_looked(matched, &base_files, checkout_wide.as_ref())
        else {
            return false;
        };
        self.files = Some(Arc::clone(&base_files));
        self.answers.look_at(&base_files);
        for mut looked in built {
            self.warn_computed(&looked.target, &looked.pending.before.computed);
            self.note_start(
                &looked.target,
                &looked.pending.before,
                &mut decided.snapshots,
            );
            let sampled = looked.pending.sampled.take();
            if sampled.is_some() {
                decided.sampled.insert(looked.target.clone());
            }
            self.wait(looked, sampled);
        }
        true
    }

    fn bundle_matches(&self, bundle: &TargetBundle) -> bool {
        bundle.root == self.loaded.root
            && bundle.prefix == self.place.repo.prefix
            && bundle.common_git_dir == self.common_git_dir
            && bundle.checkout_id == CheckoutIdentityDto::from(self.checkout_id)
            && bundle.exclude == self.place.exclude
    }

    /// Re-runs every recorded version-manager `which` probe for each matched target's effective
    /// environment and working directory, rejecting the handoff unless every manager still selects
    /// the coordinator's exact answer.
    fn verify_manager_checks(
        &self,
        matched: &[MatchedHandoff<'_>],
        checks: &[ManagerCheck],
    ) -> bool {
        if checks.is_empty() {
            return true;
        }
        let keys = self.answers.keys();
        for (target, effective, launched, _) in matched {
            let Some(run) = self.loaded.config.runs.get(target) else {
                return false;
            };
            // Only a target that needs no step takes a handoff, and its look asks every tool in
            // its own `cwd`, so each check it rests on has that `cwd`. A question asked from a
            // parent folder belongs to a target with steps, whose worker looks for itself.
            let target_cwd = run.cwd.as_deref().unwrap_or(&self.loaded.root);
            let env_dig = env_digest(keys, effective);
            for check in checks
                .iter()
                .filter(|c| c.env_digest == env_dig && c.cwd == target_cwd)
            {
                let query = check.query();
                if !is_manager_which(&query)
                    || fastgate_base::path::resolve_guarded(Path::new(&query.program)).is_none()
                {
                    return false;
                }
                let current = self.answers.ask(&query, effective, launched);
                if manager_answer_digest(keys, &current).as_deref()
                    != Some(check.answer_digest.as_str())
                {
                    return false;
                }
            }
        }
        true
    }

    fn match_handoff_entries<'h>(
        &self,
        asked: &[(String, BTreeMap<String, String>)],
        entries: &'h [TargetHandoff],
    ) -> Option<Vec<MatchedHandoff<'h>>> {
        let mut matched = Vec::with_capacity(asked.len());
        for (target, launched) in asked {
            let run = self.loaded.config.runs.get(target)?;
            let effective = effective_environment(launched, &run.env);
            let digest = self.handoff_digest(target, &effective)?;
            let entry = entries
                .iter()
                .find(|entry| entry.target == *target && entry.key_digest == digest)?;
            matched.push((target.clone(), effective, launched.clone(), entry));
        }
        Some(matched)
    }

    fn build_handoff_looked(
        &self,
        matched: Vec<MatchedHandoff<'_>>,
        base_files: &Arc<Files>,
        checkout_wide: Option<&Arc<Files>>,
    ) -> Option<Vec<Looked>> {
        let project_prefix = Path::new(&self.place.repo.prefix);
        let mut built = Vec::with_capacity(matched.len());
        for (target, effective, launched, entry) in matched {
            let attempt = Attempt::from_handoff(entry.attempt.clone(), &self.store)?;
            let inputs = fastgate_cache::declared::RunInputs::from_handoff(
                entry.inputs.clone(),
                base_files,
                checkout_wide,
                &target,
                &self.place,
                &self.loaded.project,
                until(),
            )?;
            let outputs = Outputs::from_handoff(
                entry.outputs.clone(),
                base_files.root(),
                project_prefix,
                &self.place.exclude,
                &self.loaded.root,
            )?;
            let mut before = Snapshot::new(
                entry.warning.clone(),
                Arc::clone(base_files),
                inputs,
                entry.facts.clone(),
                outputs,
            );
            before.computed = entry.computed.clone();
            before.test_files = entry.test_files.clone();
            built.push(Looked {
                target,
                pending: Pending {
                    missed: entry.missed,
                    matched: entry.matched,
                    moved: entry.moved.clone(),
                    watch: boundary::Watch::Idle,
                    observed: Vec::new(),
                    learned: boundary::Recorded::default(),
                    attempt,
                    key: entry.key.clone(),
                    grouped: entry.grouped.clone(),
                    more: entry.more,
                    failed: entry.failed.clone(),
                    looked: entry.looked,
                    before,
                    environment: effective,
                    launched,
                    sampled: entry.sampled.clone(),
                },
                note: VerdictNote {
                    ignored_pass: entry.ignored_pass.clone(),
                    ..entry.note.clone()
                },
            });
        }
        Some(built)
    }

    /// Keyed HMAC-SHA256 digest binding a target's handoff entry to its target name, effective
    /// environment, effective action/settings, preceding steps, and keyed config paths.
    fn handoff_digest(&self, target: &str, effective: &[(OsString, OsString)]) -> Option<String> {
        let run = self.loaded.config.runs.get(target)?;
        // An earlier observation cannot vouch for a mutable image at worker startup.
        if !run.resources.is_empty() {
            return None;
        }
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let steps = around::steps(&self.loaded.config, above, run);
        let part = self.scoped.get(target);
        let effective_run = part.unwrap_or(run);
        let inherits = self.inherits(run, &steps)?;
        let stepped = (&steps[..], &inherits);
        let own_action = action(self.loaded, (target, effective_run), stepped, Built::Alone)?;
        let own_settings = settings(effective_run);
        let mut h = Sha256::new_with_prefix(b"fastgate-before-handoff-v1\0");
        feed_bytes(&mut h, target.as_bytes());
        h.update([u8::from(part.is_some()), u8::from(Built::either(run))]);
        h.update((own_action.len() as u64).to_le_bytes());
        for word in &own_action {
            feed_bytes(&mut h, word.as_encoded_bytes());
        }
        feed_bytes(&mut h, &own_settings);
        h.update((above.len() as u64).to_le_bytes());
        for step in above {
            feed_bytes(&mut h, step.as_bytes());
        }
        h.update((self.configs.len() as u64).to_le_bytes());
        for cfg in &self.configs {
            feed_bytes(&mut h, cfg.as_os_str().as_encoded_bytes());
        }
        h.update((effective.len() as u64).to_le_bytes());
        for (k, v) in effective {
            feed_bytes(&mut h, k.as_encoded_bytes());
            feed_bytes(&mut h, v.as_encoded_bytes());
        }
        let inner: [u8; 32] = h.finalize().into();
        Some(fastgate_base::hex::encode(
            self.answers.keys().for_result(&inner),
        ))
    }
}

fn feed_bytes(hash: &mut Sha256, bytes: &[u8]) {
    hash.update((bytes.len() as u64).to_le_bytes());
    hash.update(bytes);
}

#[cfg(test)]
mod tests;
