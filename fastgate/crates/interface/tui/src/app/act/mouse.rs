//! The mouse: a click on a menu entry opens its page, a click on a row goes into the page and
//! selects it, a click on the selected row opens it as Enter does, and the wheel scrolls what is
//! under it. Over a setting's box, a click picks the option under it, a click outside closes it,
//! and the wheel moves the pick or scrolls a file's text. Each place comes from the same layout
//! the screen is drawn from.

use super::{Act, By};
use crate::app::keys::Where;
use crate::app::mode::{Mode, Step};
use crate::app::trail::Picker;
use crate::app::{App, Effect, Notice};
use crate::model::shape::Shows;
use crate::pages::opened::{Click, RunBox};
use crate::pages::said::Does;
use crate::shell::bars::filter::{self, Chip};
use crate::shell::detail::Laid;
use crate::shell::layout::{Body, Frame};
use crate::shell::menu::{self, Entry};
use crate::shell::table;
use crate::widgets::details::{Button, on_button};
use crate::widgets::panel;
use ratatui::crossterm::event::{MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Position;

/// What the mouse asks for, once its place on the screen is known.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Asks {
    Entry(Entry),
    /// The switch that shows only the project the view was opened in.
    ThisProject,
    /// A chip of the filter line, or a tab.
    Chip(Chip),
    /// A place among the listed rows.
    Row(usize),
    /// A target of an opened run, by its bar, its row in the table or its node in the graph, or a
    /// fold of the graph.
    Picture(Click),
    /// One of the two pictures, by its name in the title of an opened run's box.
    Shows(Shows),
    /// A place in the details of a run that does something.
    Does(Does),
    /// A button in the detail: copy, as `c` and `i` do, or open, as `o` does.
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
            Some(Asks::Wheel { menu: false, by })
                if self.turn_table(at, by) || self.read_at(at, 3 * by) || self.turn_box(at, by) =>
            {
                Vec::new()
            }
            Some(Asks::Entry(Entry::Page(page))) => self.click_page(page),
            Some(Asks::Entry(Entry::Help)) if !matches!(self.mode, Mode::Explaining { .. }) => {
                self.act(Act::Explain)
            }
            Some(Asks::Row(row)) if self.on_mark(at) && self.choose_at(row) => Vec::new(),
            Some(Asks::Row(row)) if self.turned_on_at(at) == Some(row) => self.turn_on_at(row),
            Some(Asks::Row(row)) => self.click_row(row),
            Some(Asks::Picture(Click::Target(target))) => self.click_target(at, target),
            Some(Asks::Picture(Click::Unfold(key))) => self.unfold(None, &key),
            Some(Asks::Shows(shows)) => self.show_as(shows),
            Some(Asks::Does(does)) => self.do_in_details(does),
            Some(Asks::Button(Button::Copy)) => self.act(Act::Copy),
            Some(Asks::Button(Button::CopyId)) => self.act(Act::CopyId),
            Some(Asks::Button(Button::Open)) => self.act(Act::OpenRun),
            Some(Asks::Button(Button::TurnOn)) => self.act(Act::TurnOn),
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
        let was = self.row_under();
        self.mouse_at = Some(at);
        self.dirty |= self.row_under() != was;
        self.hover_timeline(at);
        let tip = crate::shell::over::tip::at(self, at);
        // The box follows the mouse along one thing, so it is drawn again at each of its moves.
        self.dirty |= tip.is_some() || self.tip.is_some();
        self.tip = tip;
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

    /// The run that has the keys, while the window shows it.
    fn opened_in_view(&self) -> Option<(crate::cx::Cx<'_>, &crate::app::opened::Opened)> {
        let opened = self.mode.opened()?;
        let shows = matches!(self.mode, Mode::Opened(_)) && crate::shell::layout::fits(self.size);
        Some((self.cx().filter(|_| shows)?, opened))
    }

    /// The box of an opened run's time line or graph, and the line and cell of it under `at`,
    /// while that run has the keys.
    pub(crate) fn picture_at(&self, at: Position) -> Option<(RunBox<'_>, (usize, u16))> {
        let (cx, opened) = self.opened_in_view()?;
        crate::shell::opened::picture_at(&cx, opened, self.size, at)
    }

    /// Over a bar of an opened run or a row of the table under the bars, both are marked, as
    /// `Tab` would mark a target, and so is a node of its graph. A row out of view comes into it. Outside the box, the chosen
    /// target is marked again and the table follows it.
    fn hover_timeline(&mut self, at: Position) {
        let found = self.picture_at(at).map(|(picture, (line, cell))| {
            let over = picture.over(line, cell).map(|(over, _)| over);
            (over, over.and_then(|over| picture.reaching(over)))
        });
        let Some(opened) = self.mode.opened_mut() else {
            return;
        };
        let (hovered, top) = match found {
            Some((over, top)) => (over, top.or(opened.table_top)),
            None => (None, None),
        };
        if (opened.hovered, opened.table_top) != (hovered, top) {
            (opened.hovered, opened.table_top) = (hovered, top);
            self.dirty = true;
        }
    }

    /// Scrolls the table under the mouse. `false` where none is, or all of it is in view.
    fn turn_table(&mut self, at: Position, by: i8) -> bool {
        let turned = self.picture_at(at);
        let Some(top) = turned.and_then(|(picture, (line, _))| picture.turned(line, by)) else {
            return false;
        };
        if let Some(opened) = self.mode.opened_mut() {
            opened.table_top = Some(top);
        }
        self.hover_timeline(at);
        true
    }

    /// Chooses the target as `Tab` does, and the rows of the table stay where they are under the
    /// mouse.
    fn click_target(&mut self, at: Position, target: usize) -> Vec<Effect> {
        let top = self.picture_at(at).and_then(|(picture, _)| picture.top());
        match self.mode.opened_mut() {
            Some(opened) if opened.target != target => {
                opened.choose(target);
                opened.table_top = top;
            }
            _ => return Vec::new(),
        }
        self.hover_timeline(at);
        self.ask_log()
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
                None => self
                    .picture_click(at)
                    .or_else(|| self.does_at(at).map(Asks::Does))
                    .or_else(|| self.row_at(at).map(Asks::Row)),
            },
            _ => None,
        }
    }

    /// The button under `at`, or the text of the command it copies: of the detail, on a page that
    /// shows its rows, of an opened run's boxes of failures and of the
    /// command, or of a pop-up.
    pub(crate) fn button_at(&self, at: Position) -> Option<Button> {
        match &self.mode {
            Mode::Opened(opened) => {
                let cx = self.cx()?;
                crate::shell::opened::Plan::of(&cx, opened, self.size).button_at(at)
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

    /// The button under the mouse, or whose text is.
    pub(crate) fn over_button(&self) -> Option<Button> {
        let fits = crate::shell::layout::fits(self.size);
        self.button_at(self.mouse_at.filter(|_| fits)?)
    }

    /// What a click in the box of an opened run's picture asks for, its title included.
    fn picture_click(&self, at: Position) -> Option<Asks> {
        if let Some((picture, (line, cell))) = self.picture_at(at) {
            let (_, click) = picture.over(line, cell)?;
            return click.map(Asks::Picture);
        }
        let (cx, opened) = self.opened_in_view()?;
        crate::shell::opened::shows_at(&cx, opened, self.size, at).map(Asks::Shows)
    }

    /// What the place under the mouse in the details does.
    fn does_at(&self, at: Position) -> Option<Does> {
        self.pointed()?;
        Laid::under(self, at)?.does(at).cloned()
    }

    /// Where the mouse is, on a page that shows its rows.
    pub(crate) fn pointed(&self) -> Option<Position> {
        self.mouse_at
            .filter(|_| matches!(self.mode, Mode::Menu | Mode::Page))
    }

    /// The row under the mouse, of the page's list or of the open list of projects.
    pub(crate) fn row_under(&self) -> Option<usize> {
        let at = self.mouse_at?;
        match &self.mode {
            Mode::Picking(picker) => self.picked_at(picker, at),
            _ => self.row_at(at),
        }
    }

    fn picked_at(&self, picker: &Picker, at: Position) -> Option<usize> {
        let page = Frame::of(self.size).page;
        crate::shell::over::picker::row_at(picker, panel::inner(page), at)
    }

    /// The listed row drawn at `at`, on a page that shows its rows.
    fn row_at(&self, at: Position) -> Option<usize> {
        if !matches!(self.mode, Mode::Menu | Mode::Page) {
            return None;
        }
        let body = Body::of(self)?;
        table::row_at(&body, body.under(at)?)
    }

    /// The row whose button that turns it on is drawn at `at`.
    fn turned_on_at(&self, at: Position) -> Option<usize> {
        let (body, cx) = (Body::of(self)?, self.cx()?);
        let shown = (self.shown.as_ref()?, &cx);
        table::button_at(shown, &body, body.under(at)?, Button::TurnOn)
    }

    /// Whether `at` is on the mark that says whether a row is chosen.
    fn on_mark(&self, at: Position) -> bool {
        let found = Body::of(self).and_then(|body| {
            let shown = self.shown.as_ref()?;
            table::cell_at(shown, &body, body.under(at)?)
        });
        found.is_some_and(|(_, column)| column == crate::pages::CHOSEN)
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
            Chip::Temporary => return self.act(Act::Temporary),
            Chip::Source => return self.act(Act::Source),
            Chip::Against => return self.act(Act::Against),
            Chip::Tab(tab) => {
                let open = filter::tabs_of(self).map_or(0, |(_, open)| open);
                let by = tab as i8 - open as i8;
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
        let row = self.picked_at(picker, at);
        let inside = Frame::of(self.size).page.contains(at);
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
