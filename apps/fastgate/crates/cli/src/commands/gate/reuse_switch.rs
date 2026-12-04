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
    /// `--no-cache` (or `--rerun`) and `--delta-git` turn reuse off for every rung.
    pub(super) fn decide(args: &ArgMatches) -> Self {
        if args.get_flag("no-cache") {
            Self::Off(cache::BY_REQUEST)
        } else if args.contains_id("delta-git") {
            Self::Off(DELTA_GIT)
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

    fn decide(args: &[&str]) -> Reuse {
        let m = super::super::command()
            .try_get_matches_from(std::iter::once("gate").chain(args.iter().copied()))
            .expect("a gate command line");
        Reuse::decide(&m)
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
    fn a_worker_bound_to_one_decision_refuses_the_other() {
        let on = Reuse::On.bind("binding".into());
        assert_eq!(on, "binding");
        let reasons = [cache::BY_REQUEST, DELTA_GIT];
        for (index, off) in reasons.into_iter().enumerate() {
            let bound = Reuse::Off(off).bind("binding".into());
            assert_ne!(bound, on);
            for other in &reasons[index + 1..] {
                assert_ne!(bound, Reuse::Off(other).bind("binding".into()), "{off}");
            }
        }
    }
}
