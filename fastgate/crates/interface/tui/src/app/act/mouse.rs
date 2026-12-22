//! The mouse: a click on a menu entry opens its page, a click on a row goes into the page and
//! selects it, a click on the selected row opens it as Enter does, and the wheel scrolls what is
//! under it. Over a setting's box, a click picks the option under it, a click outside closes it,
//! and the wheel moves the pick or scrolls a file's text. Each place comes from the same layout
//! the screen is drawn from.

use super::{Act, By};
use crate::app::keys::Where;
use crate::app::mode::{Mode, Step};
use crate::app::{App, Effect, Notice};
use crate::model::look::Tab;
use crate::shell::bars::filter::{self, Chip};
use crate::shell::detail::Laid;
use crate::shell::layout::{Body, Frame, Piece};
use crate::shell::menu::{self, Entry};
use crate::widgets::details::{Button, on_button};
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
    /// A button in the detail: copy, as `c` does, or open, as `o` does.
    Button(Button),
    Wheel {
        menu: bool,
        by: i8,
    },
}

impl App {
    pub(crate) fn mouse(&mut self, event: MouseEvent) -> Vec<Effect> {
        // A small window shows nothing to click. The list of projects takes the mouse as its
        // keys; another field that takes text keeps the keys until Enter or Esc.
        if matches!(self.place(), Where::Small) {
            return Vec::new();
        }
        if matches!(self.mode, Mode::Picking(_)) {
            return self.picker_mouse(event);
        }
        if matches!(self.place(), Where::Typing) {
            return Vec::new();
        }
        if matches!(self.mode, Mode::Setting(_)) {
            return self.popup_mouse(event);
        }
        let at = Position::new(event.column, event.row);
        self.mouse_at = Some(at);
        match self.asks(event) {
            Some(Asks::Wheel { menu: false, by }) if self.read_at(at, 3 * by) => Vec::new(),
            Some(Asks::Entry(Entry::Page(page))) => self.click_page(page),
            Some(Asks::Entry(Entry::Help)) if !matches!(self.mode, Mode::Explaining { .. }) => {
                self.act(Act::Explain)
            }
            Some(Asks::Row(row)) => self.click_row(row),
            Some(Asks::Button(Button::Copy)) => self.act(Act::Copy),
            Some(Asks::Button(Button::Open)) => self.act(Act::OpenRun),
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
        self.mouse_at = Some(at);
        let tip = crate::shell::over::tip::at(self, at);
        // The box follows the mouse along one thing, so it is drawn again at each of its moves.
        self.dirty |= tip.is_some() || self.tip.is_some();
        self.tip = tip;
        self.hover_timeline(at);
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

    /// Over a target's row of an opened run's time line, the time line marks that target and
    /// tells its facts as `Tab` would. Anywhere else it marks the chosen target again.
    fn hover_timeline(&mut self, at: Position) {
        let found = self.cx().and_then(|cx| {
            let opened = self.mode.opened()?;
            let plan = crate::shell::opened::Plan::of(&cx, opened, self.size);
            let inside = panel::inner(plan.timeline);
            let room = crate::shell::layout::inner_room(plan.timeline);
            let line = usize::from(at.y.checked_sub(inside.y)?);
            let rows = usize::from(room.rows);
            inside.contains(at).then(|| {
                crate::pages::opened::timeline_target(&cx, opened, (room.width, rows), line)
            })?
        });
        if let Some(opened) = self.mode.opened_mut()
            && opened.hovered != found
        {
            opened.hovered = found;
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
            MouseEventKind::Down(MouseButton::Left) => match self.button_at(at) {
                Some(button) => Some(Asks::Button(button)),
                None => self.row_at(at).map(Asks::Row),
            },
            _ => None,
        }
    }

    /// The button under `at`, or the text of the command it copies: of the detail, on a page that
    /// shows its rows, of an opened run's box of failures, or of a pop-up.
    pub(crate) fn button_at(&self, at: Position) -> Option<Button> {
        match &self.mode {
            Mode::Opened(opened) => {
                let cx = self.cx()?;
                let plan = crate::shell::opened::Plan::of(&cx, opened, self.size);
                crate::shell::opened::button_at(&cx, opened, &plan, at)
            }
            Mode::Menu | Mode::Page => Laid::under(self, at)?.button_at(at),
            Mode::Setting(_) => {
                let (over, popup, _) = crate::shell::over::setting::popup(self, &self.cx()?)?;
                let area = crate::widgets::popup::area(over, popup.lines.len());
                on_button(panel::inner(area), &popup.lines, 0, at)
            }
            _ => None,
        }
    }

    /// Whether the mouse is where a click copies the command in view.
    pub(crate) fn over_command(&self) -> bool {
        let fits = crate::shell::layout::fits(self.size);
        let at = self.mouse_at.filter(|_| fits);
        at.is_some_and(|at| self.button_at(at) == Some(Button::Copy))
    }

    /// The listed row drawn at `at`, on a page that shows its rows.
    fn row_at(&self, at: Position) -> Option<usize> {
        if !matches!(self.mode, Mode::Menu | Mode::Page) {
            return None;
        }
        let body = Body::of(self)?;
        let at = body.under(at)?;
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
            Piece::Head | Piece::Gap | Piece::Heading(_) => None,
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
        self.select(row);
        Vec::new()
    }

    /// A click on a chip of the page's own lines gives the page the keys first, as a click on a
    /// row does, because a step such as opening the list of projects is the page's and the menu
    /// refuses it without a word.
    fn chip(&mut self, chip: Chip) -> Vec<Effect> {
        self.step(Step::Into);
        match chip {
            Chip::Days(days) => self.set_days(days),
            Chip::Project => return self.act(Act::Project),
            Chip::Narrowed => return self.act(Act::Narrowed),
            Chip::Tab(tab) => {
                let by = tab_steps(self.scope.look.tab, tab);
                return self.act(Act::Tab(by));
            }
        }
        Vec::new()
    }

    /// The list of projects: a click on a row picks it as Enter does, a click outside its box
    /// closes it as Esc does, and the wheel over the box moves the mark.
    fn picker_mouse(&mut self, event: MouseEvent) -> Vec<Effect> {
        let Mode::Picking(picker) = &self.mode else {
            return Vec::new();
        };
        let at = Position::new(event.column, event.row);
        let page = Frame::of(self.size).page;
        let row = crate::shell::over::picker::row_at(picker, panel::inner(page), at);
        let inside = page.contains(at);
        match event.kind {
            MouseEventKind::ScrollDown | MouseEventKind::ScrollUp if inside => {
                let by = if event.kind == MouseEventKind::ScrollUp {
                    -1
                } else {
                    1
                };
                self.shift(By::Rows(by));
                Vec::new()
            }
            MouseEventKind::Down(MouseButton::Left) => match row {
                Some(row) => {
                    if let Mode::Picking(picker) = &mut self.mode {
                        picker.at = row;
                    }
                    self.act(Act::Keep)
                }
                None if inside => Vec::new(),
                None => self.act(Act::Back),
            },
            _ => Vec::new(),
        }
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

    /// Scrolls the detail under the mouse. `false` where none is, or all of it is in view.
    fn read_at(&mut self, at: Position, by: i8) -> bool {
        let open = matches!(self.mode, Mode::Menu | Mode::Page);
        let laid = Laid::under(self, at).filter(|laid| open && laid.last_top() > 0);
        laid.is_some_and(|laid| self.read_on(&laid, by))
    }

    /// Rows move one at a time; a log, the help or a page that scrolls as a whole moves three
    /// lines, as a wheel does elsewhere.
    fn wheel(&mut self, by: i8) -> Vec<Effect> {
        let lines = if matches!(self.mode, Mode::Opened(_) | Mode::Explaining { .. }) {
            3 * by
        } else {
            self.step(Step::Into);
            if self.turn_sheet(3 * by) {
                return Vec::new();
            }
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
