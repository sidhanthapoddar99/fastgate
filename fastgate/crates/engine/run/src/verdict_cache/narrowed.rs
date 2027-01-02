//! A target that the run narrows: a Rust target to what a change reaches, any to the cases that a
//! filter takes, or the check of a tool to the files that changed.
//!
//! A pass of the whole target answers it, because that pass covers more than the run asks. Without
//! one, a pass of exactly this part does. Such a pass names the part's packages, the filter or the
//! files, so it answers neither the whole target nor another part. The key of some packages names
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
use fastgate_cache::graph::{self, Built};
use fastgate_cache::ordinary::VerdictKey;
use fastgate_workspace::config::{Reuse, RunKind};
use std::collections::BTreeSet;

/// The most packages that a note names.
const NAMED: usize = 8;

/// What a reason calls the files that the run keeps a check to.
const CHANGED: &str = "the changed files";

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
    pub(super) fn each(&self) -> impl Iterator<Item = &VerdictKey> {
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

    pub(super) fn build_reason(&self) -> Option<&'static str> {
        [true, false]
            .into_iter()
            .find_map(|grouped| match self.stands(&self.own, grouped) {
                Stands::Other(why) => Some(why),
                _ => None,
            })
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
    /// The result in the run graph that answers.
    pub(super) by_graph: Box<ByGraph>,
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
        let narrowed = self.keeps_to_some(target) || self.scoped.contains_key(target);
        narrowed && self.target_reuse(target) == Reuse::Whole
    }

    /// The files that the run keeps the check `target` to.
    fn over(&self, target: &str) -> Option<&BTreeSet<String>> {
        self.checked.get(target)?.over.as_ref()
    }

    /// Whether the run keeps `target` to some of its cases, or a check to some of its files.
    pub(super) fn keeps_to_some(&self, target: &str) -> bool {
        self.filters.on(target).is_some() || self.over(target).is_some()
    }

    /// What says which cases or files a pass of `target` is of. Empty for all. The key of a check
    /// stays that of the whole unit, which holds what each file of it says.
    pub(super) fn kept_to(&self, target: &str) -> Vec<u8> {
        match self.over(target) {
            Some(files) => serde_json::to_vec(files).expect("names are plain text"),
            None => self.filters.key(target),
        }
    }

    /// What a note says of the pass of `target` that was just stored.
    pub(super) fn stored_part(&self, target: &str) -> &'static str {
        if self.over(target).is_some() {
            "a verified pass of the changed files alone was stored"
        } else if self.filters.on(target).is_some() {
            "a verified pass of the chosen cases alone was stored"
        } else if self.scoped.contains_key(target) {
            "a verified pass of that part alone was stored"
        } else {
            "a verified pass was stored"
        }
    }

    /// What the run narrows `target` to, as a note says it. `None` for a whole target.
    pub(super) fn part(&self, target: &str) -> Option<String> {
        if self.filters.on(target).is_some() {
            return Some(CHOSEN.to_owned());
        }
        if self.over(target).is_some() {
            return Some(CHANGED.to_owned());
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
