//! The inputs of a target at one moment, as its key holds them.

use super::around::{self, Beside};
use super::{Run, tools};
use crate::language::{Languages, PassInputs};
use fastgate_cache::{
    Unkeyable,
    declared::{self, Around, Derived, Listing, RunInputs},
    input::InputStamp,
};
use fastgate_workspace::{
    config::{Loaded, RunKind},
    git::Repo,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    path::PathBuf,
    time::{Duration, Instant},
};

/// The inputs of a target at one moment, and the facts its language named that no file holds.
pub(super) struct Snapshot {
    pub(super) inputs: RunInputs,
    pub(super) facts: Vec<(String, String)>,
}

impl Snapshot {
    pub(super) fn verify_unchanged(&self, after: &Self) -> Result<(), Unkeyable> {
        self.inputs.verify_verdict_unchanged(&after.inputs)?;
        if self.toolchain_digest() != after.toolchain_digest() {
            return Err(Unkeyable("the toolchain changed during the command".into()));
        }
        if self.facts != after.facts {
            return Err(Unkeyable(
                "the packages or their test targets changed during the command".into(),
            ));
        }
        Ok(())
    }

    /// Two SHA-256 hex digests joined by `:`, covering (1) every stamp with its filesystem
    /// observation and the non-compiler facts, and (2) the compiler and Cargo version facts, so a
    /// change to only the compiler is never reported as a file change.
    pub(super) fn digest(&self) -> String {
        format!("{}:{}", self.inputs_digest(), self.toolchain_digest())
    }

    pub(super) fn inputs_digest(&self) -> String {
        let mut hash = Sha256::new_with_prefix(b"fastgate-snapshot-inputs-v1\0");
        self.inputs.feed_verdict_state(&mut hash);
        self.with_facts(hash, false)
    }

    pub(super) fn toolchain_digest(&self) -> String {
        let hash = Sha256::new_with_prefix(b"fastgate-snapshot-toolchain-v1\0");
        self.with_facts(hash, true)
    }

    /// The digest of `hash` with the compiler and Cargo facts, or with every other one, added.
    fn with_facts(&self, mut hash: Sha256, toolchain: bool) -> String {
        for (key, value) in &self.facts {
            if is_toolchain_fact(key) != toolchain {
                continue;
            }
            for part in [key, value] {
                hash.update((part.len() as u64).to_le_bytes());
                hash.update(part.as_bytes());
            }
        }
        fastgate_base::hex::encode(hash.finalize())
    }

    pub(super) fn compiler(&self) -> Option<&str> {
        self.facts
            .iter()
            .find(|(key, _)| key == "rustc")
            .map(|(_, value)| value.as_str())
    }
}

fn is_toolchain_fact(key: &str) -> bool {
    matches!(key, "rustc" | "cargo")
}

/// The read-only, thread-safe view of a run that taking a snapshot reads. `Run` itself holds a
/// `Reload` box and a shadow ledger that need not be `Sync`.
#[derive(Clone, Copy)]
pub(super) struct Reader<'a> {
    loaded: &'a Loaded,
    languages: &'a Languages<'a>,
    answers: &'a tools::Answers,
    configs: &'a [PathBuf],
    repo: &'a Repo,
    above: &'a BTreeMap<String, Vec<String>>,
}

impl<'a> Run<'a> {
    pub(super) fn reader(&self) -> Reader<'_> {
        Reader {
            loaded: self.loaded,
            languages: self.languages,
            answers: &self.answers,
            configs: &self.configs,
            repo: &self.repo,
            above: &self.above,
        }
    }
}

impl Reader<'_> {
    /// The target's inputs now, listed and stamped through `listing`, which every snapshot of the
    /// same moment shares across threads.
    pub(super) fn snapshot(
        &self,
        target: &str,
        environment: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
        prior: &[InputStamp],
        listing: &Listing<'_>,
    ) -> Result<Snapshot, Unkeyable> {
        fastgate_base::trace::record_input_snapshot();
        let loaded = self.loaded;
        let run = &loaded.config.runs[target];
        let above = self.above.get(target).map_or(&[][..], Vec::as_slice);
        let steps = around::steps(&loaded.config, above, run);
        let beside = Beside::of(loaded, run, &steps)?;
        let derived = self.derived(target, environment, launched)?;
        let cwd = run.cwd.as_deref().unwrap_or(&loaded.root);
        let which = around::which(self.answers, cwd, (environment, launched));
        let request = declared::Request {
            root: &loaded.root,
            cwd,
            compiled: &loaded.compiled,
            targets: [target].into(),
            tools: &beside.required,
            configs: self.configs,
            search: &declared::search(environment),
            project: &loaded.project,
            repo: Some(self.repo),
            around: Around {
                programs: beside.programs,
                reads: &beside.reads,
                made: &beside.made,
                which: Some(&*which),
            },
        };
        let until = Instant::now() + Duration::from_secs(4);
        // The stamps read only what Git tracks or would add, so `ignored` changes nothing here.
        let PassInputs {
            folders,
            files,
            facts,
            ignored: _,
        } = derived.unwrap_or_default();
        let derived = Derived {
            folders: &folders,
            files: &files,
        };
        let inputs =
            declared::collect_shared_verdict(&request, Some(&derived), listing, prior, until)?;
        Ok(Snapshot { inputs, facts })
    }

    /// What the target's language adds to its inputs, `None` for a command, which has none. A
    /// language that cannot name its toolchain proves no pass.
    fn derived(
        &self,
        target: &str,
        environment: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
    ) -> Result<Option<PassInputs>, Unkeyable> {
        let run = &self.loaded.config.runs[target];
        if matches!(run.kind, RunKind::Command { .. } | RunKind::PerFile(_)) {
            return Ok(None);
        }
        let ask = |query: &_| self.answers.ask(query, environment, launched);
        self.languages
            .pass_inputs(&self.loaded.root, run, launched, &ask)
            .ok_or_else(|| Unkeyable("this runner does not name its toolchain yet".into()))?
            .map(Some)
            .map_err(Unkeyable)
    }
}
