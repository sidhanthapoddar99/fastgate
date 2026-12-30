//! Analytics: where the time and the machine went, and why. It shows what `fastgate analyze`
//! says, asked with the command's own words, in five tabs. It adds nothing up by itself.

mod explain;
mod graph;
mod here;
mod say;
mod table;
mod tabs;
#[cfg(test)]
mod tests;

use crate::analysis::{Analyzed, Answer, Ask, Says};
use crate::cx::{Cx, Gap, Width};
use crate::model::study::View;
use crate::pages::lists::{Lists, Number};
use crate::pages::{Copied, Detail, Drawn, Enter, Fixed, PageModel, Room, Section, Tile};
use crate::theme::Role;
use crate::widgets::wrapped;
pub(super) use tabs::summary::three_numbers;

use here::Here;
use ratatui::text::Line;
use std::rc::Rc;
use table::{Bars, Tab};
use tabs::{compare, failures, names, reuse, summary, waits};

struct Analytics {
    view: View,
    /// The command whose answer the page shows.
    command: String,
    read: Result<Read, Gap>,
}

struct Read {
    answer: Rc<Answer>,
    numbers: Vec<Number>,
    bars: Option<Bars>,
    lists: Lists,
    nothing: String,
}

/// What the page asks of `fastgate analyze` for these choices.
pub(in crate::pages) fn asks(cx: &Cx<'_>) -> Ask {
    let scope = cx.scope;
    // An export has projects of its own.
    let project = match &scope.study.export {
        Some(export) => export.project.as_deref(),
        None => scope.project(),
    };
    scope.study.ask(project, scope.look.days, &cx.facts.time)
}

pub(crate) fn model(cx: &Cx<'_>) -> (Fixed, Box<dyn PageModel>) {
    let ask = asks(cx);
    let here = Here::of(cx, &ask);
    let read = cx.analyses.answer(&ask).map(|answer| {
        let tab = match &*answer {
            Answer::Analyzed(analyzed) => tab(&here, &analyzed.says),
            Answer::Improved(_) => Tab::default(),
        };
        Read {
            answer,
            numbers: tab.numbers,
            bars: tab.bars,
            lists: Lists::new(tab.lists),
            nothing: tab.nothing,
        }
    });
    let fixed = Fixed {
        items: (read.as_ref()).map_or_else(|_| Vec::new(), |read| read.lists.items(cx)),
        sorts: &[],
        words: explain::WORDS,
        about: explain::ABOUT,
    };
    let page = Analytics {
        view: cx.scope.study.view,
        command: here.command().text,
        read,
    };
    (fixed, Box::new(page))
}

fn tab(here: &Here<'_>, says: &Says) -> Tab {
    let runs = match says {
        Says::Summary { read, .. }
        | Says::Machine { read, .. }
        | Says::Reuse { read, .. }
        | Says::Failures { read, .. } => read.runs,
        Says::Compare { before, after, .. } => before.read.runs + after.read.runs,
        Says::Code { .. } => return Tab::default(),
    };
    if runs == 0 {
        return Tab {
            nothing: "No run is kept for these days and this project. More days may have some: t \
                      turns them."
                .into(),
            ..Tab::default()
        };
    }
    match says {
        Says::Summary {
            read,
            summary,
            worth,
            ..
        } => summary::tab(here, read, summary, worth),
        Says::Compare {
            before,
            after,
            found,
        } => compare::tab(here, (before, after), found),
        Says::Machine { read, machine } => waits::tab(here, read, machine),
        Says::Reuse { read, reuse } => reuse::tab(here, read, reuse),
        Says::Failures { read, failures } => failures::tab(here, read, failures),
        Says::Code { .. } => Tab::default(),
    }
}

impl Analytics {
    fn lists(&self) -> Option<&Lists> {
        self.read.as_ref().ok().map(|read| &read.lists)
    }

    fn bars(&self) -> Option<&Bars> {
        self.read.as_ref().ok()?.bars.as_ref()
    }

    fn analyzed(&self) -> Option<&Analyzed> {
        match &*self.read.as_ref().ok()?.answer {
            Answer::Analyzed(analyzed) => Some(analyzed),
            Answer::Improved(_) => None,
        }
    }
}

impl PageModel for Analytics {
    fn tiled(&self) -> bool {
        let bare = |read: &Read| read.numbers.is_empty();
        !self.read.as_ref().is_ok_and(bare)
    }

    fn tiles(&self, cx: &Cx<'_>) -> Vec<Tile> {
        let most = if cx.page == Width::Compact { 4 } else { 5 };
        match &self.read {
            Ok(read) => Number::tiles(cx, &read.numbers, most),
            Err(gap) => {
                let missing = names(self.view).map(|name| Number::missing(name, gap));
                Number::tiles(cx, &missing, most)
            }
        }
    }

    fn sections(&self, cx: &Cx<'_>) -> Vec<Section> {
        let sections = self.lists().map(|lists| lists.sections(cx));
        let sections = sections.filter(|sections| !sections.is_empty());
        // The box that says why there is no row has the tab's name.
        let none = || {
            vec![Section::new(
                Some(self.view.name().to_owned()),
                false,
                Vec::new(),
            )]
        };
        sections.unwrap_or_else(none)
    }

    fn row(&self, cx: &Cx<'_>, at: usize, drawn: Drawn<'_>) -> Vec<Line<'static>> {
        let lists = self.lists();
        lists.map_or_else(Vec::new, |lists| lists.row(cx, at, drawn))
    }

    fn empty(&self, cx: &Cx<'_>) -> Vec<Line<'static>> {
        let text = match &self.read {
            Err(Gap::Reading) => READING,
            Err(gap) => gap.why(),
            Ok(read) => &read.nothing,
        };
        wrapped(cx.theme, Role::Text, text, cx.wide.clamp(20, 76))
    }

    fn tells_all(&self) -> bool {
        true
    }

    fn detail(&self, cx: &Cx<'_>, at: usize, room: Room) -> Detail {
        let lists = self.lists();
        lists.map_or_else(Detail::default, |lists| lists.detail(cx, at, room))
    }

    fn graph(&self, cx: &Cx<'_>, room: Room, _: Option<usize>) -> Option<Detail> {
        Some(graph::draw(cx, self.bars()?, room))
    }

    fn graph_rows(&self, cx: &Cx<'_>) -> u16 {
        self.bars().map_or(0, |bars| graph::rows(cx, bars))
    }

    fn enter(&self, cx: &Cx<'_>, at: Option<usize>) -> Enter {
        let lists = self.lists();
        lists.map_or(Enter::Nothing, |lists| lists.enter(cx, at))
    }

    fn copy(&self, _: &Cx<'_>, at: usize) -> Copied {
        let own = self.lists().and_then(|lists| lists.copy(at));
        own.unwrap_or_else(|| Copied::whole(self.command.clone()))
    }

    fn run_id(&self, _: &Cx<'_>, at: usize) -> Option<String> {
        self.lists()?.run_id(at)
    }

    fn linked_run(&self, cx: &Cx<'_>, at: usize) -> Option<String> {
        self.lists()?.linked_run(cx, at)
    }

    fn explain(&self, cx: &Cx<'_>, _: Option<usize>) -> Vec<(String, String)> {
        explain::of(cx, (self.view, &self.command), self.analyzed())
    }
}

const READING: &str = "The runs are being read and added up. The page shows them as soon as that \
                       is done, and every other page works meanwhile.";
