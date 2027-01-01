//! The Recent page: what runs and waits now, and under it the newest runs of every project, so a
//! person sees what happened last without going into each.

pub(super) mod cells;

use crate::cx::{Cx, Gap};
use crate::fmt;
use crate::pages::now::{self, Now, Row};
use crate::pages::{
    Column, Copied, Detail, Drawn, Enter, Fixed, PageModel, Room, Section, Sort, Tile, Val,
};
use crate::say;
use crate::theme::Role;
use ratatui::text::Line;

/// The two boxes.
const LIVE: usize = 0;
const ENDED: usize = 1;

/// What runs and waits has at most this part of the list, in percent, while the runs that ended
/// need the rows, because those are what a person comes for.
const LIVE_SHARE: u16 = 40;

/// The box of what runs and waits, over the runs that ended, here and on Runs.
pub(super) fn live_box(columns: Vec<Column>) -> Section {
    Section {
        share: Some(LIVE_SHARE),
        ..Section::new(Some("Running and waiting".into()), true, columns)
    }
}

/// How many of the runs that ended are listed. Older ones are on the page of their project.
const MOST: usize = 100;

const SORTS: &[Sort] = &[
    Sort::up("Project"),
    Sort::up("What ran"),
    Sort::down("Time"),
];

const ABOUT: &str = "The runs that go on and wait now, and the newest that ended, of every project \
    in one list. Each project's older runs are on Runs.";

struct Recent {
    now: Now,
    columns: cells::Names,
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let now = Now::with(cx, MOST);
    let group = |row: &Row<'_>| match row {
        Row::Ended(_) => ENDED,
        _ => LIVE,
    };
    let mut items = now.items(cx, group);
    for (item, row) in items.iter_mut().zip(now.rows(cx)) {
        if let Some(ms) = cells::took_ms(row) {
            item.vals[2] = Val::Num(ms);
        }
    }
    let fixed = Fixed {
        items,
        sorts: SORTS,
        words: now::WORDS,
        about: ABOUT,
    };
    let columns = cells::Names::of(cx, now.rows(cx));
    (fixed, Box::new(Recent { now, columns }))
}

impl Recent {
    /// How many of its rows are runs that ended.
    fn ended(&self, cx: &Cx<'_>) -> usize {
        let ended = |row: &Row<'_>| matches!(row, Row::Ended(_));
        self.now.rows(cx).filter(ended).count()
    }
}

impl PageModel for Recent {
    fn tiled(&self) -> bool {
        false
    }

    fn tiles(&self, _: &Cx<'_>) -> Vec<Tile> {
        Vec::new()
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        let ended = self.ended(cx) as u64;
        let title = match ended {
            1 => "Last run".to_owned(),
            n => format!("Last {} runs", fmt::number(n)),
        };
        let hidden = cx.facts.aside.hidden().len() as u64;
        let left_out = (hidden > 0).then(|| {
            let projects = fmt::count(hidden, "temporary project", "temporary projects");
            let verb = if hidden == 1 { "is" } else { "are" };
            format!("{projects} {verb} left out")
        });
        let columns = |live| self.columns.columns(cx, live);
        vec![
            live_box(columns(true)),
            Section {
                left_out,
                ..Section::new(Some(title), true, columns(false))
            },
        ]
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        let row = self.now.at(cx, at);
        row.map_or_else(Vec::new, |row| cells::cells(cx, row, drawn))
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        match cx.commands() {
            Err(gap) => say::unread(cx, &gap),
            Ok(_) => self.now.empty(cx),
        }
    }

    fn instead(&self, cx: &Cx<'_>) -> Option<Detail> {
        let gap = cx.commands().err().filter(|gap| *gap != Gap::Reading)?;
        Some(Detail {
            title: Line::raw("Last runs"),
            lines: say::unread_in(cx, &gap, cx.list),
            ..Detail::default()
        })
    }

    fn tells_all(&self) -> bool {
        true
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        self.now.detail(cx, at, room)
    }

    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter {
        self.now.enter(cx, at)
    }

    fn copy(&self, cx: &Cx<'_>, at: usize) -> Copied {
        self.now.copy(cx, at)
    }

    fn run_id(&self, cx: &Cx<'_>, at: usize) -> Option<String> {
        self.now.run_id(cx, at)
    }

    fn explain(&self, cx: &Cx<'_>, at: Option<usize>) -> Vec<(String, String)> {
        self.now.explain(cx, at)
    }
}

/// The colour of what waits, here and in its cells.
const WAITS: Role = Role::Warn;
