//! The stages of one landing, and the one move between them.

use serde::Serialize;

/// A stage of a landing: the step that runs next. A landing starts at [`Stage::Resolve`] and
/// moves only through [`Stage::next`], so no step can be skipped or run twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Stage {
    /// Find the checkouts and the receiving branch, and refuse early.
    Resolve,
    /// Wait for the repository's merge lease.
    Lease,
    /// Find the merged tree with `git merge-tree`, and write the merge commit.
    Merge,
    /// Fast-forward the branch's checkout to the merge commit.
    Place,
    /// Run the project's version command and commit what it changes.
    Version,
    /// Check the exact commit that would land, in full.
    Run,
    /// Move the receiving branch by compare and swap.
    Land,
    /// Run the project's after-merge command.
    After,
    /// The landing is over.
    Done,
}

impl Stage {
    /// The stage after this one. A dry run takes no lease and stops once it knows the merged tree.
    pub fn next(self, dry_run: bool) -> Self {
        match self {
            Self::Resolve if dry_run => Self::Merge,
            Self::Resolve => Self::Lease,
            Self::Lease => Self::Merge,
            Self::Merge if dry_run => Self::Done,
            Self::Merge => Self::Place,
            Self::Place => Self::Version,
            Self::Version => Self::Run,
            Self::Run => Self::Land,
            Self::Land => Self::After,
            Self::After | Self::Done => Self::Done,
        }
    }

    /// The stage's name in reports.
    pub fn name(self) -> &'static str {
        match self {
            Self::Resolve => "resolve",
            Self::Lease => "lease",
            Self::Merge => "merge",
            Self::Place => "place",
            Self::Version => "version",
            Self::Run => "run",
            Self::Land => "land",
            Self::After => "after",
            Self::Done => "done",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Stage::{self, *};

    fn walk(dry_run: bool) -> Vec<Stage> {
        let mut stages = vec![Resolve];
        while *stages.last().unwrap() != Done {
            stages.push(stages.last().unwrap().next(dry_run));
        }
        stages
    }

    #[test]
    fn a_landing_runs_every_step_once_in_order() {
        assert_eq!(
            walk(false),
            [
                Resolve, Lease, Merge, Place, Version, Run, Land, After, Done
            ]
        );
    }

    #[test]
    fn a_dry_run_takes_no_lease_and_stops_at_the_merged_tree() {
        assert_eq!(walk(true), [Resolve, Merge, Done]);
    }

    #[test]
    fn each_move_goes_to_its_one_successor() {
        let moves = [
            (Resolve, Lease),
            (Lease, Merge),
            (Merge, Place),
            (Place, Version),
            (Version, Run),
            (Run, Land),
            (Land, After),
            (After, Done),
            (Done, Done),
        ];
        for (from, to) in moves {
            assert_eq!(from.next(false), to, "{from:?}");
        }
    }
}
