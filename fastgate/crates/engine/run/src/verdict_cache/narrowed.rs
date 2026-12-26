//! A target that the run narrows: a Rust target to what a change reaches, or any to the cases that
//! a filter takes.
//!
//! A pass of the whole target answers it, because that pass covers more than the run asks. Without
//! one, a pass of exactly this part does. The key of such a pass names the part's packages or the
//! filter, so it answers neither the whole target nor another part. The key of some packages names
//! no build, because the part's own build and the whole target's each judge the part. Where the whole
//! target builds with other targets, whose features can differ, each of the two builds has a pass of
//! its own, as it has for the whole target.
//!
//! Both rest on the files of the whole target. A test can read a file of a package that its own one
//! does not depend on, and what the config says the target reads is said of the whole target.

use super::Run;
use super::filtered::CHOSEN;
use super::graph::{ByGraph, group_of};
use crate::language::TestsFrom;
use fastgate_cache::declared::Stamps;
use fastgate_cache::graph::{self, Built};
use fastgate_cache::ordinary::{Attempt, Lookup, SampleRate, VerdictKey, VerdictPass, Within};
use fastgate_workspace::config::{Reuse, RunKind};

/// The most packages that a note names.
const NAMED: usize = 8;

/// Why a narrowed run of a `reuse: whole` target stores no pass of its part.
pub(super) const NO_PART: &str = "`reuse` is `whole`, so no part keeps a pass";

/// The keys of one pass, by the build that made it.
pub(super) struct Builds {
    pub(super) alone: VerdictKey,
    /// For a build that the target shares with its group, when the build folder decides.
    pub(super) grouped: Option<VerdictKey>,
    /// Whether `alone` is of the group's build too, because the run makes no other.
    pub(super) only_grouped: bool,
}

impl Builds {
    fn each_mut(&mut self) -> impl Iterator<Item = &mut VerdictKey> {
        std::iter::once(&mut self.alone).chain(&mut self.grouped)
    }

    fn each(&self) -> impl Iterator<Item = &VerdictKey> {
        std::iter::once(&self.alone).chain(&self.grouped)
    }
}

/// What a target's passes are stored under, for the files as they are at one moment.
pub(super) struct Keys {
    /// For what the run makes: the whole target, or a part of it.
    pub(super) own: Builds,
    /// For the whole target, when the run makes only a part.
    pub(super) whole: Option<Builds>,
    /// Which build the run makes, when a pass of the other one says nothing of it. `None` when both
    /// may answer.
    pub(super) tests_from: Option<TestsFrom>,
    /// For a failure of the target, in whole or in part and in whichever build. Those above find
    /// no pass from before the last one.
    pub(super) failed: VerdictKey,
}

/// How a pass of one build stands to a run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Stands {
    /// The run makes that build, so the pass answers it wherever it was made, and the run can
    /// repeat it.
    Same,
    /// The run may make that build, where this checkout's build folder holds it.
    Held,
    /// The run makes another build, or nobody knows which, for this reason.
    Other(&'static str),
}

const OF_OWN: &str = "it is of a build of the target's own packages, and this run takes the tests \
                      from the build of the whole group";
const OF_GROUP: &str = "it is of the build of the whole group, and this run builds the target's own \
                        packages alone";
const OF_EITHER: &str = "the build folder decides whether this run takes the tests from the build of \
                         the whole group, whose features can differ, and the run has no build \
                         folder yet";

impl Keys {
    /// How a pass of the group's build, when `grouped`, or else of the target's own stands to the
    /// run. A `builds` that has only one build (such as the whole target of a narrowed single
    /// target without a shared group) always stands as `Same`.
    fn stands(&self, builds: &Builds, grouped: bool) -> Stands {
        if builds.grouped.is_none() && !builds.only_grouped {
            return Stands::Same;
        }
        match (self.tests_from, grouped) {
            (Some(TestsFrom::OwnBuild), true) => Stands::Other(OF_GROUP),
            (Some(TestsFrom::GroupBuild), false) => Stands::Other(OF_OWN),
            (Some(TestsFrom::HeldBuild), _) => Stands::Other(OF_EITHER),
            (None, true) => Stands::Held,
            _ => Stands::Same,
        }
    }

    /// The builds that the run may take the tests from, as the run graph names them.
    pub(super) fn answering(&self) -> graph::Builds {
        // Where there is one way only, the work itself says so.
        let mut all = graph::Builds {
            sure: vec![Built::OneWay],
            if_held: Vec::new(),
        };
        for builds in self.whole.iter().chain([&self.own]) {
            for (key, grouped) in builds.each().zip([false, true]) {
                let of = match self.stands(builds, grouped) {
                    Stands::Same => &mut all.sure,
                    Stands::Held => &mut all.if_held,
                    Stands::Other(_) => continue,
                };
                if !grouped && !builds.only_grouped {
                    of.push(Built::Alone);
                } else {
                    of.push(group_of(key));
                }
            }
        }
        all
    }

    /// Every key that a pass is looked for under.
    pub(super) fn passes(&self) -> impl Iterator<Item = &VerdictKey> {
        self.own
            .each()
            .chain(self.whole.iter().flat_map(Builds::each))
    }

    pub(super) fn passes_mut(&mut self) -> impl Iterator<Item = &mut VerdictKey> {
        let whole = self.whole.iter_mut().flat_map(Builds::each_mut);
        self.own.each_mut().chain(whole)
    }
}

/// Where a pass that a look found is stored, and what it is of.
#[derive(Clone)]
pub(super) struct Place {
    pub(super) key: VerdictKey,
    /// Whether it is of the whole target although the run makes only a part.
    pub(super) whole: bool,
    /// Whether a run can repeat what it proves, and so check it. A run may build the target
    /// another way than its group did, and one that a change narrows starts only some packages.
    pub(super) checkable: bool,
    /// The result in the run graph that answers, when no pass does.
    pub(super) by_graph: Option<Box<ByGraph>>,
}

/// The first look at a target's stored passes.
pub(super) struct Found {
    pub(super) attempt: Attempt,
    pub(super) decision: Lookup<VerdictPass>,
    /// Where the pass of `decision` is, or else where the run looked for one of its own.
    pub(super) place: Place,
}

impl Run<'_> {
    /// The reuse mode of `target`: its own `reuse`, or the project's.
    pub(super) fn target_reuse(&self, target: &str) -> Reuse {
        let own = self.loaded.project.target.get(target);
        let own = own.and_then(|at| at.value.reuse.as_ref());
        own.map_or(self.loaded.config.reuse, |at| at.value)
    }

    /// Whether `target` is narrowed in this run and configured to keep passes of the whole only.
    pub(super) fn refuses_part(&self, target: &str) -> bool {
        let narrowed = self.filters.on(target).is_some() || self.scoped.contains_key(target);
        narrowed && self.target_reuse(target) == Reuse::Whole
    }

    /// Looks for a pass of `target`: that of the whole target, which may answer a part, and then
    /// that of what the run makes. Of each, one that the target built alone comes before one that
    /// this checkout made with the target's group, whose build its folder holds, but where the run's
    /// build is known, only a pass of that build answers. A pass drawn for a check is one that the
    /// run can repeat.
    pub(super) fn find(
        &self,
        target: &str,
        keys: &Keys,
        stamps: &Stamps,
        sample: SampleRate,
    ) -> Result<Found, String> {
        let passes = self.passes();
        let filtered = self.filters.on(target).is_some();
        let refuses_part = self.refuses_part(target);
        let (mut refused, mut own) = (None, None);
        let whole = keys.whole.iter().map(|builds| (builds, true));
        for (builds, whole) in whole.chain([(&keys.own, false)]) {
            if !whole && refuses_part {
                if !self.graph_decides() {
                    return Err(NO_PART.into());
                }
                let found =
                    passes.look_up(&keys.own.alone, Within::Project, stamps, SampleRate::NEVER);
                let place = Place {
                    key: keys.own.alone.clone(),
                    whole: false,
                    checkable: false,
                    by_graph: None,
                };
                return Ok(Found {
                    attempt: found.into_attempt()?.0,
                    decision: Lookup::Miss(NO_PART.to_owned()),
                    place,
                });
            }
            for (key, grouped) in builds.each().zip([false, true]) {
                let stands = keys.stands(builds, grouped);
                let checkable = stands == Stands::Same && (!whole || filtered);
                // The run needs one look of its own, also where no pass can answer it.
                let own_look = !whole && !grouped;
                // Shadow mode runs the target to compare it with the pass.
                if !checkable && !own_look && self.shadow.is_some() {
                    continue;
                }
                let made = match stands {
                    Stands::Held => Within::Checkout,
                    Stands::Same | Stands::Other(_) => Within::Project,
                };
                let found = passes.look_up(key, made, stamps, sample);
                let saved = found.saved();
                let (attempt, decision) = found.into_attempt()?;
                let decision = match decision {
                    Lookup::Hit(_) | Lookup::Sample(_) if let Stands::Other(why) = stands => {
                        Lookup::Miss(why.to_owned())
                    }
                    Lookup::Hit(_) if let Some(old) = self.too_old(target, saved) => {
                        Lookup::Miss(old)
                    }
                    Lookup::Sample(_) if !checkable => continue,
                    decision if whole && filtered => self.recall(target, decision),
                    decision => decision,
                };
                let place = Place {
                    key: key.clone(),
                    whole,
                    checkable,
                    by_graph: None,
                };
                match decision {
                    Lookup::Hit(_) | Lookup::Sample(_) => {
                        return Ok(Found {
                            attempt,
                            decision,
                            place,
                        });
                    }
                    decision => {
                        refused = refused.or_else(|| decision.refused().map(str::to_owned));
                        if own_look {
                            own = Some((attempt, decision, place));
                        }
                    }
                }
            }
        }
        let (attempt, mut decision, place) = own.expect("a run looks for a pass of its own");
        // A pass under another key was there and did not count, which says more than that none is
        // under this one.
        if let Lookup::Miss(why) = &mut decision
            && Lookup::<()>::Miss(why.clone()).refused().is_none()
            && let Some(refused) = refused
        {
            *why = refused;
        }
        Ok(Found {
            attempt,
            decision,
            place,
        })
    }

    /// What `decision`, on a pass of the whole of `target`, says of the cases that the run keeps to.
    fn recall(&self, target: &str, decision: Lookup<VerdictPass>) -> Lookup<VerdictPass> {
        let (pass, kept): (_, fn(VerdictPass) -> _) = match decision {
            Lookup::Hit(pass) => (pass, Lookup::Hit),
            Lookup::Sample(pass) => (pass, Lookup::Sample),
            none => return none,
        };
        let names = pass.names.as_ref();
        let names = names.and_then(|names| self.store.case_names(names));
        match self.recalled(target, pass, names) {
            Ok(Some(pass)) => kept(pass),
            Ok(None) => Lookup::none(),
            Err(why) => Lookup::Miss(why.to_owned()),
        }
    }

    /// What the run narrows `target` to, as a note says it. `None` for a whole target.
    pub(super) fn part(&self, target: &str) -> Option<String> {
        if self.filters.on(target).is_some() {
            return Some(CHOSEN.to_owned());
        }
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
