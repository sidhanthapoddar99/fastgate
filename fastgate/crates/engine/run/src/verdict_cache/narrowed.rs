//! A Rust target that the run narrows to what a change reaches.
//!
//! A pass of the whole target answers it, because that pass covers more than the run asks. Without
//! one, a pass of exactly this part does. The key of such a pass names the part's packages, which
//! the whole target leaves to Cargo, so it answers neither the whole target nor another part. It
//! names no build, because the part's own build and the whole target's each judge the part.
//!
//! Both rest on the files of the whole target. A test can read a file of a package that its own one
//! does not depend on, and what the config says the target reads is said of the whole target.

use super::Run;
use fastgate_cache::declared::Stamps;
use fastgate_cache::ordinary::{Attempt, Lookup, SampleRate, VerdictKey, VerdictPass};
use fastgate_workspace::config::{Reuse, RunKind};

/// The most packages that a note names.
const NAMED: usize = 8;

/// What a target's passes are stored under, for the files as they are at one moment.
pub(super) struct Keys {
    /// For what the run makes: the whole target, or a part of it.
    pub(super) own: VerdictKey,
    /// For a build that the target shares with its group, when the build folder decides.
    pub(super) grouped: Option<VerdictKey>,
    /// For the whole target, when the run makes only a part.
    pub(super) whole: Option<VerdictKey>,
    /// For a failure of the target, in whole or in part and in whichever build. The three above
    /// find no pass from before the last one.
    pub(super) failed: VerdictKey,
}

/// The first look at a target's stored passes.
pub(super) struct Found {
    pub(super) key: VerdictKey,
    pub(super) attempt: Attempt,
    pub(super) decision: Lookup<VerdictPass>,
    /// Whether `key` is for more than the run makes: the whole target, or a group's build.
    pub(super) more: bool,
    /// The keys whose pass rests on a file beside the key that is another one now.
    pub(super) moved: Vec<VerdictKey>,
}

impl Run<'_> {
    /// Looks for a pass of `target`: that of the whole target, which may answer a part, then that
    /// of what the run makes, and then one that this checkout made with the target's group, whose
    /// build its folder holds. A pass drawn for a check is of what the run makes, because the run
    /// may not repeat what another one proved.
    pub(super) fn find(
        &self,
        target: &str,
        keys: Keys,
        stamps: &Stamps,
        sample: SampleRate,
    ) -> Result<Found, String> {
        let root = &self.loaded.root;
        let mut moved = Vec::new();
        let mut look = |key: &VerdictKey| -> Result<_, String> {
            let found = self.store.lookup_verdict(root, target, key, stamps, sample);
            if found.moved() {
                moved.push(key.clone());
            }
            let (attempt, decision) = found.into_attempt().map_err(|_| {
                "the cache is disabled or its generation could not be read".to_owned()
            })?;
            let old = matches!(decision, Lookup::Hit(_))
                .then(|| self.too_old(target, key))
                .flatten();
            Ok((attempt, old.map_or(decision, Lookup::Miss)))
        };
        let mut refused = None;
        if let Some(whole) = keys.whole.filter(|_| self.shadow.is_none()) {
            let (attempt, decision) = look(&whole)?;
            if let Lookup::Hit(_) = decision {
                return Ok(Found {
                    key: whole,
                    attempt,
                    decision,
                    more: true,
                    moved,
                });
            }
            refused = decision.refused().map(str::to_owned);
        }
        if self.scoped.contains_key(target) && self.loaded.config.reuse == Reuse::Whole {
            return Err("`[cache] reuse` is \"whole\", so no part keeps a pass".into());
        }
        let (attempt, mut decision) = look(&keys.own)?;
        let grouped = keys.grouped.filter(|_| self.shadow.is_none());
        if let Lookup::Miss(_) = decision
            && let Some(grouped) = grouped.filter(|key| self.store.made_in(root, key))
        {
            let (attempt, decision) = look(&grouped)?;
            if let Lookup::Hit(_) = decision {
                return Ok(Found {
                    key: grouped,
                    attempt,
                    decision,
                    more: true,
                    moved,
                });
            }
            refused = refused.or_else(|| decision.refused().map(str::to_owned));
        }
        // A pass under another key was there and did not count, which says more than that none is
        // under this one.
        if let Lookup::Miss(why) = &mut decision
            && Lookup::<()>::Miss(why.clone()).refused().is_none()
            && let Some(refused) = refused
        {
            *why = refused;
        }
        Ok(Found {
            key: keys.own,
            attempt,
            decision,
            more: false,
            moved,
        })
    }

    /// What the run narrows `target` to, as a note says it. `None` for a whole target.
    pub(super) fn part(&self, target: &str) -> Option<String> {
        let RunKind::Rust(rust) = &self.scoped.get(target)?.kind else {
            return None;
        };
        let packages = &rust.build.packages;
        let mut named = packages[..packages.len().min(NAMED)].join(", ");
        if packages.len() > NAMED {
            named.push_str(&format!(" and {} more", packages.len() - NAMED));
        }
        Some(match rust.build.targets.named.as_slice() {
            [] => format!("the packages that the change reaches ({named})"),
            tests => format!("the test `{}` of {named}", tests.join("`, `")),
        })
    }
}
