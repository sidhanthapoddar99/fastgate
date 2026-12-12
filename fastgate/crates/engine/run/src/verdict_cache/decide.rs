//! Deciding whether targets reuse their verified passes, several at once.
//!
//! Every lookup of one decision shares one listing of the checkout, and each input is stamped once
//! for all of them. Each matching pass is then confirmed by a second look: a new listing, taken
//! after every lookup ended, stamps each input again, and a match whose inputs moved between the
//! two looks runs fresh. So a file that changed while a lookup read it never lets a target reuse a
//! pass, however many targets were decided together.

use super::key::{action, effective_environment};
use super::{Pending, Run, Snapshot, fresh};
use crate::session::ReusedPass;
use fastgate_cache::declared::Listing;
use fastgate_cache::ordinary::{
    Attempt, KeyedRun, Lookup, VerdictKey, VerdictNote, VerdictPass, VerdictScope, VerdictState,
};
use fastgate_workspace::config::RunKind;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;

/// A reused pass and the cases its runner reported as skipped.
pub type Reused = (ReusedPass, usize);

/// What one decision found: the targets that reuse a pass, those whose matching pass was drawn for
/// a verification sample, and each snapshotted target's starting digest.
#[derive(Default)]
pub struct Decided {
    pub reused: BTreeMap<String, Reused>,
    pub sampled: BTreeSet<String>,
    pub snapshots: BTreeMap<String, String>,
}

/// What a first look at one target found: its inputs, its key, the store's attempt and the note
/// that says what was decided.
struct Looked {
    target: String,
    environment: Vec<(OsString, OsString)>,
    launched: BTreeMap<String, String>,
    before: Snapshot,
    key: VerdictKey,
    attempt: Attempt,
    note: VerdictNote,
}

/// A lookup that matched a verified pass, waiting for the second look that confirms it.
struct Matched {
    looked: Looked,
    pass: VerdictPass,
}

impl Run<'_> {
    /// In a test build, draws every match for a verification sample while the file that
    /// `FG_TEST_DRAW_SAMPLES` names exists, so a test can follow a drawn target to the worker that
    /// verifies it. The test keeps the variable's value the same on every run, because a Rust
    /// target's key holds every variable, and makes or removes the file instead. Every other
    /// build draws at the default rate.
    pub fn draw_test_samples(&mut self) {
        #[cfg(feature = "test-sample")]
        if std::env::var_os("FG_TEST_RUNTIME").is_some()
            && std::env::var_os("FG_TEST_DRAW_SAMPLES")
                .is_some_and(|mark| std::path::Path::new(&mark).exists())
        {
            self.sample_every_match();
        }
    }

    /// Decides each of `asked`, a target and the environment it runs with. A target that cannot
    /// reuse a pass keeps the note that says why, and a fresh run of it stores what it proves.
    pub fn decide_all(&mut self, asked: &[(String, BTreeMap<String, String>)]) -> Decided {
        let mut decided = Decided::default();
        if !self.config_matches() {
            for (target, _) in asked {
                self.refuse(target, "the config changed before verdict lookup");
            }
            return decided;
        }
        let matched = self.look_up_all(asked, &mut decided.snapshots);
        for target in asked.iter().map(|(target, _)| target) {
            if self
                .pending
                .get(target)
                .is_some_and(|p| p.sampled.is_some())
            {
                decided.sampled.insert(target.clone());
            }
        }
        if !matched.is_empty() {
            self.confirm_all(matched, &mut decided);
        }
        decided
    }

    /// Takes only the starting snapshot digest of each target in `asked`, sharing one listing and
    /// touching no cached verdicts. Used by shadow mode, where workers decide reuse themselves but
    /// still need the coordinator's starting snapshot to guard shared builds.
    pub fn snapshots(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
    ) -> BTreeMap<String, String> {
        let mut digests = BTreeMap::new();
        if !self.config_matches() {
            return digests;
        }
        let loaded = self.loaded;
        let listing = Listing::of(&loaded.compiled);
        for (target, environment) in asked {
            let rust = matches!(self.loaded.config.runs[target].kind, RunKind::Rust(_));
            let effective = effective_environment(environment, rust);
            let prior = self.tree.as_ref().map_or_else(Vec::new, |tree| {
                self.store.tree_prior(&self.loaded.root, target, tree)
            });
            if let Ok(before) = self.snapshot(target, &effective, environment, &prior, &listing) {
                digests.insert(target.clone(), before.digest());
            }
        }
        digests
    }

    /// The first look at every asked target, through one listing of this moment. Returns the
    /// matches that wait for their second look.
    fn look_up_all(
        &mut self,
        asked: &[(String, BTreeMap<String, String>)],
        snapshots: &mut BTreeMap<String, String>,
    ) -> Vec<Matched> {
        let loaded = self.loaded;
        let lookups = Listing::of(&loaded.compiled);
        let mut matched = Vec::new();
        for (target, environment) in asked {
            match self.look_up(target, environment, &lookups, snapshots) {
                Ok(Some(found)) => matched.push(found),
                Ok(None) => {}
                Err(why) => self.refuse(target, why),
            }
        }
        matched
    }

    /// The second look at every match, through a listing taken after every first look ended, then
    /// the config and each target's cache generation, read once more.
    fn confirm_all(&mut self, matched: Vec<Matched>, decided: &mut Decided) {
        if self.answers.has_shared() {
            // A worker that matched a cached pass using coordinator pre-run metadata asks Cargo
            // fresh before confirming reuse.
            self.answers.reset();
        }
        let loaded = self.loaded;
        let confirmations = Listing::of(&loaded.compiled);
        let mut confirmed = Vec::new();
        for found in matched {
            match self.look_again(&found, &confirmations) {
                Ok(()) => confirmed.push(found),
                Err(why) => self.refuse(&found.looked.target, why),
            }
        }
        // One config check after every second look covers each of them.
        let config = !confirmed.is_empty() && self.config_matches();
        for found in confirmed {
            if !config || !self.store.confirm_verdict(&found.looked.attempt) {
                let why = "the config or cache generation changed during lookup";
                self.refuse(&found.looked.target, why);
                continue;
            }
            let target = found.looked.target.clone();
            match self.settle(found) {
                Some(reused) => {
                    decided.reused.insert(target, reused);
                }
                None => {
                    decided.sampled.insert(target);
                }
            }
        }
    }

    fn refuse(&mut self, target: &str, why: impl Into<String>) {
        self.decisions.insert(target.into(), (None, fresh(why)));
    }

    /// The first look: the target's inputs and key, and the pass the store holds for that key. A
    /// miss, or a match drawn for a sample outside shadow mode, is decided here.
    fn look_up(
        &mut self,
        target: &str,
        environment: &BTreeMap<String, String>,
        listing: &Listing<'_>,
        snapshots: &mut BTreeMap<String, String>,
    ) -> Result<Option<Matched>, String> {
        let rust = matches!(self.loaded.config.runs[target].kind, RunKind::Rust(_));
        let launched = environment.clone();
        let environment = effective_environment(environment, rust);
        let (before, key) = {
            let _snap = fastgate_base::trace::target_span("cache_before_snapshot", target);
            self.keyed(target, &environment, &launched, listing)?
        };
        snapshots.insert(target.to_owned(), before.digest());
        let (attempt, decision) = self
            .store
            .lookup_verdict(
                &self.loaded.root,
                target,
                &key,
                before.inputs.stamps(),
                self.sample,
            )
            .into_attempt()
            .map_err(|_| "the cache is disabled or its generation could not be read")?;
        let mut note = fresh("there is no matching verified pass");
        let diff = self.store.verdict_changes(&self.loaded.root, target, &key);
        note.changed = diff.parts;
        note.changed_environment = diff.environment;
        if let Some(detail) = note.changed_environment.describe() {
            note.why.push_str(" (");
            note.why.push_str(&detail);
            note.why.push(')');
        }
        let looked = Looked {
            target: target.into(),
            environment,
            launched,
            before,
            key,
            attempt,
            note,
        };
        Ok(self.sort(looked, decision))
    }

    /// A first look's match, which waits for its second look, or else the decision kept: a miss,
    /// or outside shadow mode a match drawn for a sample. Shadow mode checks a match as a hit
    /// would, then runs fresh to compare.
    fn sort(&mut self, mut looked: Looked, decision: Lookup<VerdictPass>) -> Option<Matched> {
        match decision {
            Lookup::Hit(pass) => Some(Matched { looked, pass }),
            Lookup::Sample(pass) if self.shadow.is_some() => Some(Matched { looked, pass }),
            Lookup::Sample(pass) => {
                looked.note.state = VerdictState::Sampled;
                looked.note.why = "a fresh run was selected to verify a matching pass".into();
                looked.note.origin = Some(pass.origin.clone());
                self.wait(looked, Some(pass));
                None
            }
            _ => {
                self.wait(looked, None);
                None
            }
        }
    }

    /// Keeps the note of a target that runs fresh, and what its run needs to store the pass it
    /// proves, or to compare with `sampled`, the matching pass it verifies.
    fn wait(&mut self, looked: Looked, sampled: Option<VerdictPass>) {
        let Looked {
            target,
            environment,
            launched,
            before,
            key,
            attempt,
            note,
        } = looked;
        self.decisions
            .insert(target.clone(), (Some(key.clone()), note));
        let pending = Pending {
            attempt,
            key,
            before,
            environment,
            launched,
            sampled,
        };
        self.pending.insert(target, pending);
    }

    /// The target's inputs as they are now and the key they give with its action and environment.
    fn keyed(
        &mut self,
        target: &str,
        environment: &[(OsString, OsString)],
        launched: &BTreeMap<String, String>,
        listing: &Listing<'_>,
    ) -> Result<(Snapshot, VerdictKey), String> {
        // A Merkle tree can locate previous stat hints. The live inventory still
        // verifies membership and each hint's identity, including untracked inputs.
        let prior = self.tree.as_ref().map_or_else(Vec::new, |tree| {
            self.store.tree_prior(&self.loaded.root, target, tree)
        });
        let before = self
            .snapshot(target, environment, launched, &prior, listing)
            .map_err(|why| why.0)?;
        let run = &self.loaded.config.runs[target];
        let action = action(self.loaded, run).ok_or("the runner has no whole-target proof")?;
        let key = self.store.verdict_key_with(
            VerdictScope {
                root: &self.loaded.root,
                common_git_dir: &self.common_git_dir,
                project_prefix: &self.repo.prefix,
            },
            target,
            KeyedRun {
                action: &action,
                environment,
                configs: &self.configs,
                inputs: before.inputs.stamps(),
                facts: &before.facts,
            },
        );
        Ok((before, key))
    }

    /// The second look: the match's inputs and toolchain read again through `listing`, taken
    /// after every first look of this decision ended.
    fn look_again(&mut self, found: &Matched, listing: &Listing<'_>) -> Result<(), String> {
        let looked = &found.looked;
        let after = {
            let _snap = fastgate_base::trace::target_span("cache_confirm_snapshot", &looked.target);
            self.snapshot(
                &looked.target,
                &looked.environment,
                &looked.launched,
                looked.before.inputs.stamps(),
                listing,
            )
            .map_err(|why| why.0)?
        };
        looked.before.verify_unchanged(&after).map_err(|why| why.0)
    }

    /// A confirmed match: reused, or in shadow mode run fresh to compare with it.
    fn settle(&mut self, found: Matched) -> Option<Reused> {
        let Matched { mut looked, pass } = found;
        looked.note.origin = Some(pass.origin.clone());
        if let Some(ledger) = self.shadow.as_mut() {
            looked.note.state = VerdictState::Sampled;
            looked.note.why = "shadow mode: a matching verified pass was found, and the target \
                               runs fresh to check it"
                .into();
            ledger.would_reuse(&looked.target, &pass.origin);
            self.wait(looked, Some(pass));
            return None;
        }
        let Looked {
            target,
            key,
            mut note,
            ..
        } = looked;
        note.state = VerdictState::Reused;
        note.why =
            "the action, tools, environment and declared inputs match a verified pass".into();
        self.decisions.insert(target, (Some(key), note));
        let reused = ReusedPass {
            origin: pass.origin,
            passed: pass.counts.passed.get(),
        };
        Some((reused, pass.counts.skipped))
    }
}
