//! The mouse: a click on a menu entry opens its page, a click on a row goes into the page and
//! selects it, a click on the selected row opens it as Enter does, as one click does on a setup
//! page, and the wheel scrolls what is under it. Over a setting's pop-up, a click picks the option
//! under it, a click outside closes it, and the wheel moves the pick. Each place comes from the same layout the screen is drawn from.

use super::{Act, By};
use crate::app::keys::Where;
use crate::app::mode::{Mode, Step};
use crate::app::trail::Choice;
use crate::app::{App, Effect, Notice};
use crate::model::look::Tab;
use crate::shell::bars::filter::{self, Chip};
use crate::shell::layout::{Body, Frame, Piece};
use crate::shell::menu::{self, Entry};
use crate::widgets::panel;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::{Position, Rect};

/// What the mouse asks for, once its place on the screen is known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Asks {
    Entry(Entry),
    /// The switch that shows only the project the view was opened in.
    ThisProject,
    /// A chip of the filter line, or of Analytics' tabs.
    Chip(Chip),
    /// A place among the listed rows.
    Row(usize),
    Wheel {
        menu: bool,
        by: i8,
    },
}

impl App {
    pub(crate) fn mouse(&mut self, event: MouseEvent) -> Vec<Effect> {
        // A field that takes text keeps the keys until Enter or Esc, and a small window shows
        // nothing to click.
        if matches!(self.place(), Where::Typing | Where::Small) {
            return Vec::new();
        }
        if matches!(self.mode, Mode::Setting(_)) {
            return self.popup_mouse(event);
        }
        match self.asks(event) {
            Some(Asks::Entry(Entry::Page(page))) => self.click_page(page),
            Some(Asks::Entry(Entry::Help)) if !matches!(self.mode, Mode::Explaining { .. }) => {
                self.act(Act::Explain)
            }
            Some(Asks::Row(row)) => self.click_row(row),
            Some(Asks::ThisProject) => self.this_project(),
            Some(Asks::Chip(chip)) => self.chip(chip),
            Some(Asks::Wheel { menu: true, by }) if matches!(self.mode, Mode::Menu) => {
                self.act(Act::Turn(by))
            }
            Some(Asks::Wheel { by, .. }) => self.wheel(by),
            _ => Vec::new(),
        }
    }

    /// Says in words what the part under the mouse shows, and stops when the mouse leaves it.
    pub(crate) fn hover(&mut self, event: MouseEvent) {
        let at = Position::new(event.column, event.row);
        let frame = Frame::of(self.size);
        let says = crate::shell::layout::fits(self.size)
            .then(|| menu::hover_at(self, frame.menu, frame.named(), at))
            .flatten();
        let next = match (says, &self.notice) {
            (Some(says), _) => Some(Notice::Hover(says)),
            (None, Some(Notice::Hover(_))) => None,
            (None, _) => return,
        };
        if next != self.notice {
            self.notice = next;
            self.dirty = true;
        }
    }

    fn asks(&self, event: MouseEvent) -> Option<Asks> {
        let at = Position::new(event.column, event.row);
        let frame = Frame::of(self.size);
        let on_menu = frame.menu.contains(at);
        match event.kind {
            MouseEventKind::ScrollDown => Some(Asks::Wheel {
                menu: on_menu,
                by: 1,
            }),
            MouseEventKind::ScrollUp => Some(Asks::Wheel {
                menu: on_menu,
                by: -1,
            }),
            MouseEventKind::Down(MouseButton::Left) if on_menu => {
                let named = frame.named();
                let switch =
                    menu::switch_at(self, frame.menu, named, at).then_some(Asks::ThisProject);
                switch.or_else(|| menu::entry_at(frame.menu, at.y).map(Asks::Entry))
            }
            MouseEventKind::Down(MouseButton::Left) if frame.filter.contains(at) => {
                filter::chip_at(self, frame.filter, at).map(Asks::Chip)
            }
            MouseEventKind::Down(MouseButton::Left) if frame.title.contains(at) => {
                filter::tab_at(self, frame.title, at).map(Asks::Chip)
            }
            MouseEventKind::Down(MouseButton::Left) => self.row_at(at).map(Asks::Row),
            _ => None,
        }
    }

    /// The listed row drawn at `at`, on a page that shows its rows.
    fn row_at(&self, at: Position) -> Option<usize> {
        if !matches!(self.mode, Mode::Menu | Mode::Page) {
            return None;
        }
        let body = Body::of(self)?;
        let boxed = body.boxes.iter().find(|b| b.area.contains(at))?;
        let inner = panel::inner(boxed.area);
        let line = Rect {
            x: boxed.area.x,
            width: boxed.area.width,
            ..inner
        };
        if !line.contains(at) {
            return None;
        }
        match boxed.lines.get(usize::from(at.y - inner.y))? {
            Piece::Row(row) => Some(*row),
            Piece::Head => None,
        }
    }

    /// The page opens with the menu holding the keys, as the arrows in the menu leave it.
    fn click_page(&mut self, page: crate::pages::Page) -> Vec<Effect> {
        self.go(page);
        self.step(Step::Out);
        Vec::new()
    }

    fn click_row(&mut self, row: usize) -> Vec<Effect> {
        if matches!(self.mode, Mode::Page) && self.position() == Some(row) {
            return self.act(Act::Enter);
        }
        self.step(Step::Into);
        let key = self
            .shown
            .as_ref()
            .and_then(|s| s.keys().get(row).map(|k| (*k).clone()));
        if let Some(key) = key {
            self.state_mut().choice = Choice::Row { key, at: row };
        }
        // A setup row has nothing to see but its pop-up, so one click opens it.
        if self.page.is_setup() {
            return self.act(Act::Enter);
        }
        Vec::new()
    }

    fn chip(&mut self, chip: Chip) -> Vec<Effect> {
        match chip {
            Chip::Days(days) => self.set_days(days),
            Chip::Project => return self.act(Act::Project),
            Chip::Tab(tab) => {
                let by = tab_steps(self.scope.look.tab, tab);
                return self.act(Act::Tab(by));
            }
        }
        Vec::new()
    }

    /// Only the project the view was opened in, or all again. Outside a project, why not.
    fn this_project(&mut self) -> Vec<Effect> {
        let Some(here) = self.cx().and_then(|cx| cx.facts.here.clone()) else {
            self.say("Open fastgate tui in a project, a folder with a fastgate.toml that has run, to filter by it.");
            return Vec::new();
        };
        self.scope.project = match self.scope.project.as_ref() == Some(&here) {
            true => None,
            false => Some(here),
        };
        self.need = crate::app::Need::Person;
        Vec::new()
    }

    /// Rows move one at a time; a log or the help moves three lines, as a wheel does elsewhere.
    fn wheel(&mut self, by: i8) -> Vec<Effect> {
        let lines = if matches!(self.mode, Mode::Opened(_) | Mode::Explaining { .. }) {
            3 * by
        } else {
            self.step(Step::Into);
            by
        };
        self.act(Act::Move(By::Rows(lines)))
    }
}

/// How many steps turn the tabs from `from` to `to`.
fn tab_steps(from: Tab, to: Tab) -> i8 {
    let at = |t: Tab| Tab::ALL.iter().position(|x| *x == t).unwrap_or(0) as i8;
    at(to) - at(from)
}
