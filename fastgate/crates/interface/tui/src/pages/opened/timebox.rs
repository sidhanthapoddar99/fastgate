//! The time line's box: the bars, and under them the table of what the time of each went into.
//! Drawing it, the mouse over it and the wheel all ask this one place, so they agree on what
//! stands on which line.

use super::TIMELINE;
use super::table::{self, View};
use super::timeline::{self, Row};
use crate::app::opened::{OpenTarget, Opened, Spot, What};
use crate::cx::Cx;
use crate::pages::said::Tip;
use fastgate_status::CommandRun;
use ratatui::text::Line;

pub(crate) struct TimeBox<'a> {
    opened: &'a Opened,
    run: &'a CommandRun,
    bars: Vec<Row>,
    table: Option<View>,
}

/// Every line that the bars could take, the scale included.
fn bars(opened: &Opened, run: &CommandRun, targets: &[OpenTarget<'_>], most: usize) -> Vec<Row> {
    timeline::rows(run, targets, opened.target, most.saturating_sub(1))
}

impl<'a> TimeBox<'a> {
    /// What stands in `lines` lines. The bars keep their least lines, then the table has its
    /// least or gives way whole; what is left goes to the bars, then to the table. `None` for a
    /// cause whose run is gone.
    pub(crate) fn of(opened: &'a Opened, lines: usize) -> Option<Self> {
        let What::Run(run) = &opened.what else {
            return None;
        };
        let targets = opened.targets();
        let (least, _) = table::needs(run, &targets);
        let all = 1 + bars(opened, run, &targets, usize::MAX).len();
        let room = match least > 0 && lines >= TIMELINE.min(all) + least {
            true => lines - least,
            false => lines,
        };
        let left = lines.saturating_sub(room.min(all));
        Some(Self {
            bars: bars(opened, run, &targets, room),
            table: View::of(opened, run, &targets, left),
            opened,
            run,
        })
    }

    /// The lines it takes when there is room for all of them.
    pub(crate) fn wanted(opened: &Opened) -> usize {
        let What::Run(run) = &opened.what else {
            return 0;
        };
        let targets = opened.targets();
        let (_, table) = table::needs(run, &targets);
        1 + bars(opened, run, &targets, usize::MAX).len() + table
    }

    /// The lines it fills, which can be fewer than it was given.
    pub(crate) fn height(&self) -> usize {
        1 + self.bars.len() + self.table.as_ref().map_or(0, View::height)
    }

    pub(crate) fn lines(&self, cx: &Cx<'_>, width: u16) -> Vec<Line<'static>> {
        let mut lines = timeline::lines(cx, self.opened, self.run, (width, &self.bars));
        if let Some(view) = &self.table {
            lines.extend(table::lines(cx, self.opened, self.run, (view, width)));
        }
        lines
    }

    /// The table, and which of its lines this one is.
    fn in_table(&self, line: usize) -> Option<(&View, usize)> {
        let view = self.table.as_ref()?;
        Some((view, line.checked_sub(1 + self.bars.len())?))
    }

    /// What the bar or the row on this line tells of.
    pub(crate) fn spot(&self, line: usize) -> Option<Spot> {
        match self.in_table(line) {
            Some((view, line)) => view.spot(line),
            None => self.bars.get(line.checked_sub(1)?)?.spot(),
        }
    }

    /// The lines that stand out: the bar and the row of what is under the mouse, else of the
    /// chosen target.
    pub(crate) fn marked(&self) -> Vec<usize> {
        let shown = self.opened.shown();
        let told = self.bars.iter().enumerate();
        let bars = told.filter(|(_, row)| row.tells_of(shown));
        let row = self.table.as_ref().and_then(|view| view.line(shown));
        bars.map(|(at, _)| 1 + at)
            .chain(row.map(|line| 1 + self.bars.len() + line))
            .collect()
    }

    /// All that is known of the row of the table on this line. A bar has its row for that, so it
    /// tells it only where there is no room for the table.
    pub(crate) fn tip(&self, line: usize) -> Option<Tip> {
        if self.table.is_some() && self.in_table(line).is_none() {
            return None;
        }
        table::tip(self.run, &self.opened.targets(), self.spot(line)?)
    }

    /// The first row of the table that is in view.
    pub(crate) fn top(&self) -> Option<usize> {
        self.table.as_ref().map(View::top)
    }

    /// The same once this has its row in view, when it has none now.
    pub(crate) fn reaching(&self, spot: Spot) -> Option<usize> {
        self.table.as_ref()?.reaching(spot)
    }

    /// The same after a turn of the wheel on this line. `None` outside the table, and where all
    /// of it is in view.
    pub(crate) fn turned(&self, line: usize, by: i8) -> Option<usize> {
        self.in_table(line)?.0.turned(by)
    }
}
