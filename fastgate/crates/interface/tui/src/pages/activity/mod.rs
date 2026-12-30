//! The Activity page: who runs fastgate, how often, and what it tests and costs, from the store's
//! sums, which the program reads only while this page shows. Five tabs share the key numbers on top;
//! each has a graph across the page whose selected column is the selected row.

mod data;
mod every;
mod explain;
mod say;
mod sums;
mod tabs;
#[cfg(test)]
mod tests;
mod tiles;
mod timeline;

pub(in crate::pages) use every::{Every, One};

use tabs::{agents, calendar, counts, machine, summary};

use crate::cx::{Cx, Gap};
use crate::model::look::{Days, Look, Tab};
use crate::pages::{Copied, Detail, Drawn, Enter, Fixed, Item, PageModel, Room, Section, Tile};
use crate::theme::Role;
use crate::widgets::wrapped;
use data::Data;
use ratatui::text::Line;

struct Activity {
    look: Look,
    data: Result<Data, Gap>,
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let look = cx.scope.look;
    let data = cx.activity().map(|a| Data::of(cx, a));
    let items: Vec<Item> = match &data {
        Ok(d) if d.now.runs > 0 || look.tab == Tab::Calendar => items(cx, look.tab, d),
        _ => Vec::new(),
    };
    let fixed = Fixed {
        items,
        sorts: match look.tab {
            Tab::Summary | Tab::Agents => summary::SORTS,
            _ => &[],
        },
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    (fixed, Box::new(Activity { look, data }))
}

fn items(cx: &Cx<'_>, tab: Tab, data: &Data) -> Vec<Item> {
    match tab {
        Tab::Summary | Tab::Agents => summary::items(data),
        Tab::Runs | Tab::Machine => timeline::items(cx, data),
        Tab::Calendar => calendar::items(),
    }
}

/// The list has room for few columns: beside the detail, or on a small terminal. What it leaves
/// out, the detail says.
fn few(cx: &Cx<'_>) -> bool {
    cx.narrow() || cx.width == crate::cx::Width::Compact
}

impl Activity {
    fn starter(&self, at: usize) -> Option<(&Data, &data::Starter)> {
        let data = self.data.as_ref().ok()?;
        Some((data, data.starters.get(at)?))
    }
}

impl PageModel for Activity {
    /// None before the store has a run, because every number would be a zero that says nothing.
    fn tiled(&self) -> bool {
        self.data.as_ref().is_ok_and(|data| data.kept)
    }

    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        match &self.data {
            Ok(data) if data.kept => tiles::tiles(cx, &data.numbers(cx)),
            _ => Vec::new(),
        }
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        match self.look.tab {
            Tab::Summary => summary::sections(cx),
            Tab::Runs => counts::sections(cx),
            Tab::Machine => machine::sections(cx),
            Tab::Agents => agents::sections(cx),
            Tab::Calendar => calendar::sections(cx),
        }
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        let Ok(data) = &self.data else {
            return Vec::new();
        };
        let mut cells = match self.look.tab {
            Tab::Summary => self
                .starter(at)
                .map_or_else(Vec::new, |(d, s)| summary::cells(cx, d, s, drawn)),
            Tab::Runs => timeline::cells(cx, data, at, drawn, counts::cell),
            Tab::Machine => timeline::cells(cx, data, at, drawn, machine::cell),
            Tab::Agents => self
                .starter(at)
                .map_or_else(Vec::new, |(_, s)| agents::cells(cx, s, drawn)),
            Tab::Calendar => calendar::cells(cx, data, at),
        };
        // A slot without numbers has the graphs' sign for one in each cell.
        let fill = cells.last().cloned().unwrap_or_default();
        cells.resize(drawn.columns.len(), fill);
        cells
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let t = cx.theme;
        let text = match &self.data {
            Err(Gap::Reading) => "The sums are being read.".to_owned(),
            Err(gap) => format!("The sums could not be read: {}.", gap.why()),
            Ok(data) if !data.kept => {
                "No run is kept yet. Every `fastgate run` adds to these numbers.".to_owned()
            }
            Ok(_) => match self.look.days {
                Days::Today => "No run today.".to_owned(),
                days => format!("No run in the {}.", days.name().to_lowercase()),
            },
        };
        wrapped(t, Role::Text, &text, 76)
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        let Ok(data) = &self.data else {
            return Detail::default();
        };
        match self.look.tab {
            Tab::Summary => self
                .starter(at)
                .map_or_else(Detail::default, |(d, s)| summary::detail(cx, d, s, room)),
            Tab::Runs => counts::detail(cx, data, at, room),
            Tab::Machine => machine::detail(cx, data, at, room),
            Tab::Agents => self
                .starter(at)
                .map_or_else(Detail::default, |(d, s)| agents::detail(cx, d, s, room)),
            Tab::Calendar => calendar::detail(cx, data, at, room),
        }
    }

    fn graph(&self, cx: &Cx<'_>, room: Room, at: Option<usize>) -> Option<Detail> {
        let data = self.data.as_ref().ok()?;
        match self.look.tab {
            Tab::Summary => summary::graph(cx, data, room),
            Tab::Runs => counts::graph(cx, data, room, at),
            Tab::Machine => machine::graph(cx, data, room, at),
            Tab::Agents => agents::graph(cx, data, room, at),
            Tab::Calendar => calendar::graph(cx, data, room, at),
        }
    }

    fn graph_rows(&self, cx: &Cx<'_>) -> u16 {
        let Ok(data) = &self.data else {
            return 0;
        };
        if data.now.runs == 0 && self.look.tab != Tab::Calendar {
            return 0;
        }
        match self.look.tab {
            Tab::Summary => summary::graph_rows(cx, data),
            Tab::Runs => counts::rows(cx),
            Tab::Machine => machine::rows(cx),
            Tab::Agents => agents::rows(data),
            Tab::Calendar => calendar::rows(),
        }
    }

    /// Under Summary's short list, where the detail stands beside it: what the graph counts each
    /// day, in the same bars as the Runs tab, so a person sees the days without turning a tab.
    fn below(&self, cx: &Cx<'_>, room: Room) -> Option<Detail> {
        let data = self.data.as_ref().ok().filter(|d| d.now.runs > 0)?;
        match self.look.tab {
            Tab::Summary => counts::graph(cx, data, room, None),
            _ => None,
        }
    }

    fn below_rows(&self, cx: &Cx<'_>) -> u16 {
        let shown = self.data.as_ref().is_ok_and(|d| d.now.runs > 0);
        match (self.look.tab, shown) {
            (Tab::Summary, true) => counts::below_rows(cx),
            _ => 0,
        }
    }

    fn enter(&self, _cx: &Cx<'_>, _at: Option<usize>) -> Enter {
        Enter::Nothing
    }

    /// The command that prints the page's numbers for the days shown, to hand to an agent.
    fn copy(&self, _cx: &Cx<'_>, _at: usize) -> Copied {
        Copied::Text {
            text: format!(
                "fastgate status --machine --json --activity {}",
                match self.look.days {
                    Days::Kept => "all".to_owned(),
                    days => days.count().to_string(),
                }
            ),
            folder: None,
            note: None,
        }
    }

    fn explain(&self, cx: &Cx<'_>, _at: Option<usize>) -> Vec<(String, String)> {
        let Ok(data) = &self.data else {
            return Vec::new();
        };
        explain::explain(cx, data)
    }
}
