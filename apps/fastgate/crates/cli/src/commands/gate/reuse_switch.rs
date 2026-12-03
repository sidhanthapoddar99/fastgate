//! The one decision whether a gate may reuse stored verdicts. The supervisor makes it before it
//! admits a lane and binds each lane worker to it; the worker makes it again from the same command
//! line and environment, so the two can never run a lane with different reuse.

use crate::runview::cache;
use clap::ArgMatches;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reuse {
    On,
    Off(&'static str),
}

/// The reason `--delta-git` gives: it is `--delta` for a machine with no store, so it reads and
/// writes no verdict.
pub(super) const DELTA_GIT: &str = "reuse is off for --delta-git";

impl Reuse {
    /// `--no-cache`, or its alias `--rerun`, then `--delta-git`, then `CTL_MERGE=1`, turn reuse
    /// off for every rung.
    pub(super) fn decide(args: &ArgMatches) -> Self {
        Self::from_switches(
            args.get_flag("no-cache"),
            args.contains_id("delta-git"),
            cache::landing(),
        )
    }

    fn from_switches(no_cache: bool, delta_git: bool, landing: bool) -> Self {
        if no_cache {
            Self::Off(cache::BY_REQUEST)
        } else if delta_git {
            Self::Off(DELTA_GIT)
        } else if landing {
            Self::Off(cache::LANDING)
        } else {
            Self::On
        }
    }

    /// Why every rung runs fresh, or `None` when the rungs may reuse.
    pub(super) fn bypass(self) -> Option<&'static str> {
        match self {
            Self::On => None,
            Self::Off(why) => Some(why),
        }
    }

    /// The lane worker's binding with this decision in it, so a worker whose own decision differs
    /// from its supervisor's refuses the lane instead of running it with other reuse.
    pub(super) fn bind(self, binding: String) -> String {
        match self {
            Self::On => binding,
            Self::Off(why) => format!("{binding} without reuse: {why}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DELTA_GIT, Reuse};
    use crate::runview::cache;

    /// The decision from a gate command line, read as `decide` reads it, with no landing.
    fn decide(args: &[&str]) -> Reuse {
        let m = super::super::command()
            .try_get_matches_from(std::iter::once("gate").chain(args.iter().copied()))
            .expect("a gate command line");
        Reuse::from_switches(m.get_flag("no-cache"), m.contains_id("delta-git"), false)
    }

    #[test]
    fn no_cache_and_its_rerun_alias_turn_reuse_off() {
        assert_eq!(decide(&[]), Reuse::On);
        for flag in ["--no-cache", "--rerun"] {
            assert_eq!(decide(&[flag]), Reuse::Off(cache::BY_REQUEST), "{flag}");
        }
    }

    #[test]
    fn delta_git_turns_reuse_off_and_names_itself() {
        assert_eq!(decide(&["--delta", "HEAD~1"]), Reuse::On);
        assert_eq!(decide(&["--delta-git", "HEAD~1"]), Reuse::Off(DELTA_GIT));
        assert_eq!(
            decide(&["--delta-git", "HEAD~1", "--no-cache"]),
            Reuse::Off(cache::BY_REQUEST)
        );
    }

    #[test]
    fn landing_turns_reuse_off_and_a_request_names_itself_first() {
        assert_eq!(
            Reuse::from_switches(false, false, true),
            Reuse::Off(cache::LANDING)
        );
        assert_eq!(
            Reuse::from_switches(true, false, true),
            Reuse::Off(cache::BY_REQUEST)
        );
        assert_eq!(
            Reuse::from_switches(false, true, true),
            Reuse::Off(DELTA_GIT)
        );
    }

    #[test]
    fn a_worker_bound_to_one_decision_refuses_the_other() {
        let on = Reuse::On.bind("binding".into());
        assert_eq!(on, "binding");
        let reasons = [cache::BY_REQUEST, DELTA_GIT, cache::LANDING];
        for (index, off) in reasons.into_iter().enumerate() {
            let bound = Reuse::Off(off).bind("binding".into());
            assert_ne!(bound, on);
            for other in &reasons[index + 1..] {
                assert_ne!(bound, Reuse::Off(other).bind("binding".into()), "{off}");
            }
        }
    }
}
