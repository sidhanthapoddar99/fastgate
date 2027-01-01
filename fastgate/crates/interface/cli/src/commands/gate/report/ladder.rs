//! The gate's rungs by name, and which of them can have run beside the others.

use super::Row;
use crate::commands::native_check::Kind;
use fastgate_workspace::select::Rung;
use serde::{Deserialize, Serialize};
use std::ops::{Index, IndexMut};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(in crate::commands) enum Step {
    Lint,
    Typecheck,
    Test,
    Check,
}

impl Step {
    /// The rungs in the order they run and the report lists them.
    pub(in crate::commands) const ALL: [Self; 4] =
        [Self::Lint, Self::Typecheck, Self::Test, Self::Check];

    pub(in crate::commands) fn name(self) -> &'static str {
        match self {
            Self::Lint => "lint",
            Self::Typecheck => "typecheck",
            Self::Test => "test",
            Self::Check => "check",
        }
    }

    /// The native checks that run on it.
    pub(in crate::commands::gate) fn native(self) -> Option<Kind> {
        match self {
            Self::Lint => Some(Kind::Lint),
            Self::Typecheck => Some(Kind::Typecheck),
            Self::Test | Self::Check => None,
        }
    }

    /// The rungs of the config whose command units run on it.
    pub(in crate::commands::gate) fn units(self) -> &'static [Rung] {
        match (self.native(), self) {
            (Some(kind), _) => kind.rungs(),
            (None, Self::Check) => &[Rung::Check],
            (None, _) => &[Rung::Test],
        }
    }
}

/// A row for each rung, found by its name.
#[derive(Serialize, Deserialize)]
pub(in crate::commands::gate) struct Rungs([Row; 4]);

impl Rungs {
    pub(super) fn none_ran() -> Self {
        Self(Step::ALL.map(Row::skipped))
    }

    /// The rows in the order of [`Step::ALL`].
    pub(super) fn iter(&self) -> impl Iterator<Item = &Row> {
        self.0.iter()
    }

    /// Whether these are the rows of all rungs, each in its place, as another process wrote them.
    pub(super) fn whole(&self) -> bool {
        self.iter().map(|row| row.step).eq(Step::ALL)
    }

    /// Takes the row that a rung ended with.
    pub(in crate::commands::gate) fn tell(&mut self, row: Row) {
        let step = row.step;
        self[step] = row;
    }

    /// What may stand beside a red rung, and beside one that did not run: whether `step`, one of
    /// `asked`, can have started. It starts only once every rung before it has ended, and none of
    /// them stopped the gate, which a red one does unless the gate `goes_on` after a failure.
    pub(super) fn may_run(&self, step: Step, asked: &[Step], goes_on: bool) -> bool {
        let mut before = asked.iter().take_while(|one| **one != step);
        asked.contains(&step) && before.all(|one| self[*one].status.lets_the_next_run(goes_on))
    }
}

impl Index<Step> for Rungs {
    type Output = Row;

    fn index(&self, step: Step) -> &Row {
        &self.0[step as usize]
    }
}

impl IndexMut<Step> for Rungs {
    fn index_mut(&mut self, step: Step) -> &mut Row {
        &mut self.0[step as usize]
    }
}

#[test]
fn the_config_knows_the_order_of_the_rungs() {
    let turns = |step: Step| step.units().iter().map(|rung| rung.turn());
    let turns: Vec<u8> = Step::ALL.into_iter().flat_map(turns).collect();
    assert!(turns.is_sorted(), "{turns:?}");
    assert_eq!(turns.last(), Some(&3));
}
