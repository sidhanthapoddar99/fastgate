//! The time line's box: the bars, and under them the table of what the time of each went into.
//! Drawing it, the mouse over it and the wheel all ask this one place, so they agree on what
//! stands on which line. The details of a run show the same in a box that scrolls.

use super::TIMELINE;
use super::table::{self, View};
use super::timeline::{self, Row};
use crate::app::opened::{OpenTarget, Opened, Spot, What, targets_of};
use crate::cx::Cx;
use crate::pages::ran;
use crate::pages::said::{Said, Tip};
use fastgate_status::CommandRun;
use ratatui::text::Line;

/// A run as the bars and the table draw it.
pub(super) struct Drawn<'a> {
    pub(super) run: &'a CommandRun,
    pub(super) targets: Vec<OpenTarget<'a>>,
    /// The target whose log is in view. `None` where all rows have room and none is chosen.
    pub(super) chosen: Option<usize>,
    /// What is marked.
    pub(super) shown: Option<Spot>,
}

pub(crate) struct TimeBox<'a> {
    drawn: Drawn<'a>,
    bars: Vec<Row>,
    table: Option<View>,
}

/// Every line that the bars could take, the scale included.
fn bars(drawn: &Drawn<'_>, most: usize) -> Vec<Row> {
    timeline::rows(drawn, most.saturating_sub(1))
}

impl<'a> Drawn<'a> {
    /// `None` for a cause whose run is gone.
    fn of(opened: &'a Opened) -> Option<Self> {
        let What::Run(run) = &opened.what else {
            return None;
        };
        Some(Self {
            run,
            targets: opened.targets(),
            chosen: Some(opened.target),
            shown: Some(opened.shown()),
        })
    }
}

/// The same bars and the same table in a box that scrolls, so that every target has its row. The
/// mouse over a row says all that is known of it, and over the bar of the run what each part is.
pub(crate) fn scrolled(cx: &Cx<'_>, run: &CommandRun, width: u16) -> Said {
    let drawn = Drawn {
        run,
        targets: targets_of(run),
        chosen: None,
        shown: None,
    };
    let mut said = Said::default();
    let rows = bars(&drawn, usize::MAX);
    let mut lines = timeline::lines(cx, &drawn, (width, &rows)).into_iter();
    said.add(lines.next());
    for (row, line) in rows.iter().zip(lines) {
        match row {
            Row::Whole => said.parts(line, timeline::parts(cx, &drawn, width)),
            Row::Build(at) => match ran::shared_build(run, *at) {
                Some(tip) => said.told(line, tip),
                None => said.add([line]),
            },
            Row::Target(at) => said.told(line, table::tip(cx, &drawn, Spot::Target(*at))),
            Row::ReusedOne(at) => said.told(line, ran::reused(&run.reused[*at])),
            _ => said.add([line]),
        }
    }
    let Some(view) = View::whole(&drawn) else {
        return said;
    };
    let lines = table::lines(cx, &drawn, (&view, width));
    for (at, line) in lines.into_iter().enumerate() {
        match view.spot(at) {
            Some(spot) => said.told(line, table::tip(cx, &drawn, spot)),
            None => said.add([line]),
        }
    }
    said
}

impl<'a> TimeBox<'a> {
    /// What stands in `lines` lines. The bars keep their least lines, then the table has its
    /// least or gives way whole; what is left goes to the bars, then to the table. `None` for a
    /// cause whose run is gone.
    pub(crate) fn of(opened: &'a Opened, lines: usize) -> Option<Self> {
        let drawn = Drawn::of(opened)?;
        let (least, _) = table::needs(&drawn);
        let all = 1 + bars(&drawn, usize::MAX).len();
        let room = match least > 0 && lines >= TIMELINE.min(all) + least {
            true => lines - least,
            false => lines,
        };
        let left = lines.saturating_sub(room.min(all));
        Some(Self {
            bars: bars(&drawn, room),
            table: View::of(&drawn, opened.table_top, left),
            drawn,
        })
    }

    /// The lines it takes when there is room for all of them.
    pub(crate) fn wanted(opened: &Opened) -> usize {
        Drawn::of(opened).map_or(0, |drawn| {
            let (_, table) = table::needs(&drawn);
            1 + bars(&drawn, usize::MAX).len() + table
        })
    }

    /// The lines it fills, which can be fewer than it was given.
    pub(crate) fn height(&self) -> usize {
        1 + self.bars.len() + self.table.as_ref().map_or(0, View::height)
    }

    pub(crate) fn lines(&self, cx: &Cx<'_>, width: u16) -> Vec<Line<'static>> {
        let mut lines = timeline::lines(cx, &self.drawn, (width, &self.bars));
        if let Some(view) = &self.table {
            lines.extend(table::lines(cx, &self.drawn, (view, width)));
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
        let Some(shown) = self.drawn.shown else {
            return Vec::new();
        };
        let told = self.bars.iter().enumerate();
        let bars = told.filter(|(_, row)| row.tells_of(shown));
        let row = self.table.as_ref().and_then(|view| view.line(shown));
        bars.map(|(at, _)| 1 + at)
            .chain(row.map(|line| 1 + self.bars.len() + line))
            .collect()
    }

    /// All that is known of the row of the table on this line. A bar has its row for that, so it
    /// tells it only where there is no room for the table. A build has no row there.
    pub(crate) fn tip(&self, cx: &Cx<'_>, line: usize) -> Option<Tip> {
        let bar = line.checked_sub(1).and_then(|at| self.bars.get(at));
        if let Some(Row::Build(at)) = bar {
            return ran::shared_build(self.drawn.run, *at);
        }
        if self.table.is_some() && self.in_table(line).is_none() {
            return None;
        }
        Some(table::tip(cx, &self.drawn, self.spot(line)?))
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
