//! The one decision whether a gate may reuse stored verdicts. The supervisor makes it before it
//! admits a lane and binds each lane worker to it; the worker makes it again from the same command
//! line and environment, so the two can never run a lane with different reuse.

use crate::runview::cache;
use clap::ArgMatches;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Reuse {
    On,
    Landing,
    Off(&'static str),
}

/// The reason `--delta-git` gives: it is `--delta` for a machine with no store, so it reads and
/// writes no verdict.
pub(super) const DELTA_GIT: &str = "reuse is off for --delta-git";

impl Reuse {
    /// A landing opts in through the checkout-locking gate supervisor.
    pub(super) fn decide(args: &ArgMatches, landing: bool) -> Self {
        if args.get_flag("no-cache") {
            Self::Off(cache::BY_REQUEST)
        } else if args.contains_id("delta-git") {
            Self::Off(DELTA_GIT)
        } else if landing {
            if args.get_flag("landing-reuse") { Self::Landing } else { Self::Off(cache::LANDING) }
        } else {
            Self::On
        }
    }

    pub(super) fn enabled(self) -> bool {
        !matches!(self, Self::Off(_))
    }

    /// Why every rung runs fresh, or `None` when the rungs may reuse.
    pub(super) fn bypass(self) -> Option<&'static str> {
        match self {
            Self::On | Self::Landing => None,
            Self::Off(why) => Some(why),
        }
    }

    /// The lane worker's binding with this decision in it, so a worker whose own decision differs
    /// from its supervisor's refuses the lane instead of running it with other reuse.
    pub(super) fn bind(self, binding: String) -> String {
        match self {
            Self::On => binding,
            Self::Landing => format!("{binding} with restricted landing reuse"),
            Self::Off(why) => format!("{binding} without reuse: {why}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{DELTA_GIT, Reuse};
    use crate::runview::cache;

    fn decide(args: &[&str], landing: bool) -> Reuse {
        let m = super::super::command()
            .try_get_matches_from(std::iter::once("gate").chain(args.iter().copied()))
            .expect("a gate command line");
        Reuse::decide(&m, landing)
    }

    #[test]
    fn no_cache_and_its_rerun_alias_turn_reuse_off() {
        assert_eq!(decide(&[], false), Reuse::On);
        for flag in ["--no-cache", "--rerun"] {
            assert_eq!(
                decide(&[flag], false),
                Reuse::Off(cache::BY_REQUEST),
                "{flag}"
            );
        }
    }

    #[test]
    fn delta_git_turns_reuse_off_and_names_itself() {
        assert_eq!(decide(&["--delta", "HEAD~1"], false), Reuse::On);
        assert_eq!(
            decide(&["--delta-git", "HEAD~1"], false),
            Reuse::Off(DELTA_GIT)
        );
        assert_eq!(
            decide(&["--delta-git", "HEAD~1", "--no-cache"], false),
            Reuse::Off(cache::BY_REQUEST)
        );
    }

    #[test]
    fn landing_turns_reuse_off_and_a_request_names_itself_first() {
        assert_eq!(decide(&[], true), Reuse::Off(cache::LANDING));
        assert_eq!(decide(&["--delta", "HEAD", "--landing-reuse"], true), Reuse::Landing);
        assert_eq!(decide(&["--no-cache"], true), Reuse::Off(cache::BY_REQUEST));
        assert_eq!(
            decide(&["--delta-git", "HEAD~1"], true),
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
