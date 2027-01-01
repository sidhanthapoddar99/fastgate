//! Moving: the selected row, the log, the matches in it, the list of projects and the help.

use super::By;
use crate::app::App;
use crate::app::mode::{Mode, SettingPage};
use crate::app::trail::Choice;
use crate::pages::opened;
use crate::shell::detail::Laid;
use crate::shell::opened::Plan;
use crate::shell::{help, layout};

impl App {
    pub(super) fn shift(&mut self, by: By) {
        match &mut self.mode {
            Mode::Page | Mode::Finding => self.shift_row(by),
            Mode::Picking(picker) => {
                let rows = picker.shown().len();
                picker.at = moved(picker.at, rows, 10, by);
            }
            Mode::FindingInLog(_) => match by {
                By::Rows(by) | By::Screens(by) => self.show_match(by),
                By::First | By::Last => {}
            },
            Mode::Opened(_) => self.shift_log(by),
            Mode::Explaining { .. } => self.shift_help(by),
            // The menu's arrows turn the page. A reason is for the row that it was asked for.
            Mode::Menu | Mode::Reasoning(_) => {}
            Mode::Setting(page) => match page {
                SettingPage::Words => self.shift_words(by),
                SettingPage::Choice(choice) => super::setting::pick_by(choice, by),
                SettingPage::Editor(editor) => super::setting::edit_by(editor, by),
                SettingPage::File(file) => {
                    let rows = crate::shell::over::file::rows(self.size);
                    super::file::scroll_by(file, by, rows);
                }
                SettingPage::Advice(preview) => {
                    let rows = crate::shell::over::advice::rows(self.size);
                    // The first line in view goes no further than fills the box.
                    let tops = preview.offers.len().saturating_sub(rows) + 1;
                    preview.top = moved(preview.top, tops, rows, by);
                }
                SettingPage::Removal(asks) => match by {
                    By::Rows(by) => asks.pick(by > 0),
                    By::First => asks.pick(false),
                    By::Last => asks.pick(true),
                    By::Screens(_) => {
                        let rows = crate::shell::over::removal::rows(self.size);
                        let listed = crate::shell::over::removal::listed(asks);
                        let tops = listed.saturating_sub(rows) + 1;
                        asks.top = moved(asks.top, tops, rows, by);
                    }
                },
            },
        }
    }

    fn shift_words(&mut self, by: By) {
        let read = self
            .cx()
            .and_then(|cx| crate::shell::over::setting::reading(self, &cx));
        if let Some(read) = read {
            let last = read.detail.lines.len().saturating_sub(read.rows);
            let top = moved(read.top, last + 1, read.rows, by);
            self.state_mut().read = Some((read.key, top));
        }
    }

    /// Any of these pins the row it lands on, except the way back to the page's own first row.
    fn shift_row(&mut self, by: By) {
        let Some(at) = self.position() else {
            return;
        };
        let paged = self
            .shown
            .as_ref()
            .and_then(|s| Some((s.paged()?, s.rows.len() - s.before_window())));
        // End past the runs read asks for the bottom of the list; its last row is selected then.
        self.runs_end = by == By::Last && paged.is_some_and(|(p, rows)| p.offset + rows < p.total);
        if by == By::First {
            self.follow_lead();
            return;
        }
        let screen = layout::Body::of(self).map_or(1, |body| body.screen(Some(at)));
        let Some(shown) = &self.shown else {
            return;
        };
        let to = moved(at, shown.rows.len(), screen, by);
        // End goes to the last row read, and from there to the bottom.
        let to = match by {
            By::Last => Some(to),
            _ => shown.step(at, to),
        };
        match to {
            Some(to) => self.select_seen(to),
            None => self.follow_lead(),
        }
    }

    /// Back to the page's own first row, which the page follows from then on.
    fn follow_lead(&mut self) {
        self.state_mut().choice = Choice::Lead;
        self.state_mut().top = 0;
    }

    /// Selects the row, and brings it into view with what belongs to it.
    pub(super) fn select_seen(&mut self, at: usize) {
        self.select(at);
        if let Some(top) = layout::Body::of(self).and_then(|body| body.landed(at)) {
            self.state_mut().top = top;
        }
    }

    /// Selects the listed row at this place, and pins it.
    pub(in crate::app) fn select(&mut self, at: usize) {
        let shown = self.shown.as_ref();
        let key = shown.and_then(|s| s.keys().get(at).map(|key| (*key).clone()));
        if let Some(key) = key {
            self.state_mut().choice = Choice::Row { key, at };
        }
    }

    /// Scrolls the selected row's detail, from the keys.
    pub(super) fn read_detail(&mut self, by: i8) {
        let laid = self.cx().and_then(|cx| {
            let body = layout::Body::of(self).filter(|body| body.sheet.is_none())?;
            Laid::of(self, &cx, body.detail)
        });
        match laid {
            Some(laid) if laid.last_top() > 0 => {
                self.read_on(&laid, by);
            }
            _ => self.say("The details are all in view."),
        }
    }

    /// So many lines of the detail further, up to its last screen.
    pub(super) fn read_on(&mut self, laid: &Laid, by: i8) -> bool {
        let top = moved(laid.top, laid.last_top() + 1, 1, By::Rows(by));
        self.state_mut().read = Some((laid.key.clone(), top));
        true
    }

    /// Turns a page that scrolls as a whole by so many lines, the selection with it once its row
    /// leaves the screen. `false` on a page whose lists scroll on their own.
    pub(super) fn turn_sheet(&mut self, by: i8) -> bool {
        let Some(at) = self.position().filter(|_| matches!(self.mode, Mode::Page)) else {
            return false;
        };
        let Some((top, row)) = layout::Body::of(self).and_then(|body| body.wheeled(by, at)) else {
            return false;
        };
        self.state_mut().top = top;
        if row != at {
            self.select(row);
        }
        true
    }

    /// Turns the box under the mouse that shows only some of its rows. `false` where none is, or its
    /// rows end that way, so the page turns.
    pub(super) fn turn_box(&mut self, at: ratatui::layout::Position, by: i8) -> bool {
        if !matches!(self.mode, Mode::Menu | Mode::Page) {
            return false;
        }
        let found = layout::Body::of(self).and_then(|body| {
            let at = body.under(at)?;
            let boxed = body
                .boxes
                .into_iter()
                .find(|b| b.limited && b.area.contains(at))?;
            let sum = usize::from(boxed.sum);
            let shown = boxed.shown() - sum;
            let last = (boxed.rows.len() - sum).saturating_sub(shown);
            let top = boxed.top.saturating_add_signed(by.into()).min(last);
            let rows = boxed.rows[..boxed.rows.len() - sum].to_vec();
            (top != boxed.top).then_some((rows, top, shown))
        });
        let Some((rows, top, shown)) = found else {
            return false;
        };
        self.step(crate::app::mode::Step::Into);
        self.state_mut().rows = top;
        // The selection never leaves the screen: a row of the box moves with it.
        let at = self.position().filter(|at| rows.contains(at));
        if let Some(at) = at {
            let near = at.clamp(rows[top], rows[top + shown - 1]);
            self.select(near);
        }
        true
    }

    fn shift_log(&mut self, by: By) {
        let (Some(opened), Some(cx)) = (self.mode.opened(), self.cx()) else {
            return;
        };
        let room = Plan::of(&cx, opened, self.size).log_room();
        if opened.log.read().is_none() {
            return;
        }
        let rows = opened::log_rows(&cx, opened, room).max(1);
        let last = opened::last_top(opened, room);
        let top = match by {
            By::Last => last,
            // A match can stand below the last screen's top, and a step down does not go up.
            by => moved(opened.top, last.max(opened.top) + 1, rows, by),
        };
        if let Some(opened) = self.mode.opened_mut() {
            opened.top = top;
        }
    }

    fn shift_help(&mut self, by: By) {
        // The page shows a window of the help's sheet, as tall as the page.
        let page = layout::Frame::of(self.size).unfiltered();
        let rows = usize::from(page.height);
        let lines = usize::from(help::sheet(self, page.width).height);
        if let Mode::Explaining { top, .. } = &mut self.mode {
            *top = moved(*top, (lines + 1).saturating_sub(rows), rows, by);
        }
    }

    pub(super) fn show_match(&mut self, by: i8) {
        let Some(opened) = self.mode.opened_mut() else {
            return;
        };
        let empty = opened.find.is_empty();
        match opened.show_match(by) {
            None if empty => self.say("Nothing to look for yet. / searches the log."),
            None => self.say("The log does not hold this text."),
            Some(true) if by > 0 => self.say("Back to the first match."),
            Some(true) => self.say("Back to the last match."),
            Some(false) => {}
        }
    }

    /// Keeps the selected row in view. A window too small to show the table moves nothing, so the
    /// same rows are there when it grows again.
    pub(in crate::app) fn scroll(&mut self) {
        if !layout::fits(self.size) {
            return;
        }
        if let Some(body) = layout::Body::of(self) {
            let rows = body.boxes.iter().find(|b| b.limited).map(|b| b.top);
            self.state_mut().top = body.top();
            if let Some(rows) = rows {
                self.state_mut().rows = rows;
            }
        }
    }
}

/// `at` after the move, among `count` places with `screen` of them in view. A screen moves one
/// less than it shows, so one row stays to read on from.
fn moved(at: usize, count: usize, screen: usize, by: By) -> usize {
    let last = count.saturating_sub(1);
    let step = |by: i8, by_one: usize| {
        let far = usize::from(by.unsigned_abs()) * by_one;
        match by {
            ..0 => at.saturating_sub(far),
            _ => at.saturating_add(far),
        }
    };
    let to = match by {
        By::Rows(by) => step(by, 1),
        By::Screens(by) => step(by, screen.saturating_sub(1).max(1)),
        By::First => 0,
        By::Last => last,
    };
    to.min(last)
}
