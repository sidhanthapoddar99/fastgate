//! Which rows of the table are in view, and on which line each stands.

use crate::app::opened::{OpenTarget, Opened, Spot};
use crate::model::runs::silent;
use fastgate_status::CommandRun;

/// The heading and the last row, the run itself. They are always in view.
const ENDS: usize = 2;
/// The rule over the table and the one over its last row. They say how many rows are out of
/// view, so that takes no row.
const RULES: usize = 2;
/// With its heading and its last row, the table has at most this many rows.
const MOST: usize = 10;
/// And at least this many, or as many as it has. With less room it is left out.
const LEAST: usize = 4;

/// The rows between the heading and the last one, in the order of the bars. None for a run that
/// started no target, and for one stopped too early, whose first lines say all that is known.
fn spots(run: &CommandRun, targets: &[OpenTarget<'_>]) -> Vec<Spot> {
    if silent(run).is_some() || targets.is_empty() {
        return Vec::new();
    }
    let parts = run.parts.read().copied().unwrap_or_default();
    let before = (parts.waited_ms.saturating_add(parts.ready_ms) > 0).then_some(Spot::Startup);
    let after = (parts.finished_ms > 0).then_some(Spot::Finishing);
    let ran = (0..targets.len()).map(Spot::Target);
    before.into_iter().chain(ran).chain(after).collect()
}

/// The lines the table takes at least and at most. 0 for a run without a table.
pub(in crate::pages::opened) fn needs(
    run: &CommandRun,
    targets: &[OpenTarget<'_>],
) -> (usize, usize) {
    match spots(run, targets).len() {
        0 => (0, 0),
        rows => (
            rows.min(LEAST - ENDS) + ENDS + RULES,
            rows.min(MOST - ENDS) + ENDS + RULES,
        ),
    }
}

/// The table in so many lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::pages::opened) struct View {
    spots: Vec<Spot>,
    /// The first of them in view.
    top: usize,
    /// How many are.
    rows: usize,
}

impl View {
    /// `None` without a table, or in fewer lines than it needs.
    pub(in crate::pages::opened) fn of(
        opened: &Opened,
        run: &CommandRun,
        targets: &[OpenTarget<'_>],
        lines: usize,
    ) -> Option<Self> {
        let (least, most) = needs(run, targets);
        if least == 0 || lines < least {
            return None;
        }
        let mut view = Self {
            spots: spots(run, targets),
            top: 0,
            rows: lines.min(most) - ENDS - RULES,
        };
        let follows = || view.reaching(Spot::Target(opened.target)).unwrap_or(0);
        view.top = opened.table_top.unwrap_or_else(follows).min(view.last());
        Some(view)
    }

    /// The furthest it scrolls.
    fn last(&self) -> usize {
        self.spots.len() - self.rows
    }

    pub(in crate::pages::opened) fn height(&self) -> usize {
        self.rows + ENDS + RULES
    }

    pub(in crate::pages::opened) fn top(&self) -> usize {
        self.top
    }

    pub(super) fn in_view(&self) -> &[Spot] {
        &self.spots[self.top..self.top + self.rows]
    }

    /// Every row, for columns that keep their widths while it scrolls.
    pub(super) fn all(&self) -> &[Spot] {
        &self.spots
    }

    /// The rows out of view over and under those in view.
    pub(super) fn hidden(&self) -> (usize, usize) {
        (self.top, self.last() - self.top)
    }

    /// What this line of the table tells of. Nothing for its heading and its rules.
    pub(in crate::pages::opened) fn spot(&self, line: usize) -> Option<Spot> {
        match line.checked_sub(ENDS)? {
            row if row < self.rows => self.in_view().get(row).copied(),
            row if row == self.rows + 1 => Some(Spot::Whole),
            _ => None,
        }
    }

    /// The line that tells of this, when it is in view.
    pub(in crate::pages::opened) fn line(&self, spot: Spot) -> Option<usize> {
        (0..self.height()).find(|line| self.spot(*line) == Some(spot))
    }

    /// The first row in view after a turn of the wheel. `None` when every row is in view.
    pub(in crate::pages::opened) fn turned(&self, by: i8) -> Option<usize> {
        (self.last() > 0).then(|| {
            self.top
                .saturating_add_signed(isize::from(by))
                .min(self.last())
        })
    }

    /// The first row in view once the table moved as little as shows this one. `None` when it is
    /// in view, or has no row.
    pub(in crate::pages::opened) fn reaching(&self, spot: Spot) -> Option<usize> {
        let at = self.spots.iter().position(|s| *s == spot)?;
        match at {
            _ if at < self.top => Some(at),
            _ if at >= self.top + self.rows => Some(at + 1 - self.rows),
            _ => None,
        }
    }
}
