//! The pages, the choices and the picks, with no I/O. Every change goes through [`Form::step`].

use crate::theme::Scheme;

/// The options a leap passes in a shared row, such as 1 GiB in steps of 128 MiB.
const LEAP: usize = 8;

/// One option of a choice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opt {
    /// As shown, such as `25%`.
    pub label: String,
    /// What picking it means for the person, in a sentence.
    pub says: String,
    /// What it does on this machine, drawn under the options while it is picked.
    pub sketch: Option<Sketch>,
    /// The row it shares with its neighbours, such as `manual`, where the left and right arrows
    /// move between them. `None` for an option with a row of its own.
    pub row: Option<Row>,
    /// Whether what it means is a warning, such as an option that turns a saving off.
    pub warns: bool,
}

/// A row of options shown as one, such as a count of cores set by hand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    /// The option the row starts on when the person moves onto it.
    pub entry: bool,
}

/// A small drawing of what an option does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sketch {
    /// A share of a whole, such as the cores tests may use of all cores.
    Meter(Meter),
    /// Lines as the person would see them, such as the end of a run.
    Lines(Vec<String>),
    /// Runs side by side as bars of time, like a Gantt chart: what each case builds, tests and
    /// saves.
    Chart(Vec<Lane>),
}

/// One case in a chart, such as `Nothing changed`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lane {
    pub label: String,
    /// The parts in the order they happen.
    pub parts: Vec<Part>,
    /// A word after the bar, such as `0.3 s`.
    pub note: String,
}

/// A stretch of time in a lane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Part {
    pub kind: Kind,
    /// Tenths of a second.
    pub tenths: u32,
}

/// What a stretch of time is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Build,
    Test,
}

/// `filled` of `whole`, with a word for each part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Meter {
    /// Recommended amount and unit. The far end marks the full machine.
    pub marks: Option<(u64, String)>,
    pub filled: u64,
    /// A part already taken by something else, drawn after the filled part; 0 for none.
    pub taken: u64,
    pub whole: u64,
    /// Says what the filled part is, such as `12 cores for tests`.
    pub filled_is: String,
    /// Says what the taken part is, such as `40 GiB in use now`.
    pub taken_is: String,
    /// Says what the rest is, such as `4 kept free`.
    pub rest_is: String,
}

/// One setting the person can choose.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    /// The caller's name for it, such as `reserve.cpu`.
    pub key: String,
    pub title: String,
    /// A word or two for the row of steps, such as `Cores`.
    pub short: String,
    /// What the setting is about, in a sentence or two.
    pub helps: String,
    /// The head over the picked option's sketch, such as `On this machine`.
    pub shows: String,
    /// The options. A choice has at least one.
    pub options: Vec<Opt>,
    /// The option fastgate recommends.
    pub recommended: usize,
    /// The option picked now.
    pub picked: usize,
    /// Whether the options are theme names, so the screen draws in the picked one.
    pub theme: bool,
}

impl Choice {
    /// The picked option's text.
    pub fn picked_label(&self) -> &str {
        &self.options[self.picked].label
    }

    /// The first and the last option of the row that holds option `at`.
    pub(super) fn row_of(&self, at: usize) -> (usize, usize) {
        let Some(name) = self.options[at].row.as_ref().map(|r| &r.name) else {
            return (at, at);
        };
        let same = |i: &usize| self.options[*i].row.as_ref().map(|r| &r.name) == Some(name);
        let first = (0..at).rev().take_while(same).last().unwrap_or(at);
        let last = (at + 1..self.options.len())
            .take_while(same)
            .last()
            .unwrap_or(at);
        (first, last)
    }

    /// The option to pick when the person moves onto the row of option `at`.
    pub(super) fn entry(&self, at: usize) -> usize {
        let (first, last) = self.row_of(at);
        (first..=last)
            .find(|i| self.options[*i].row.as_ref().is_some_and(|r| r.entry))
            .unwrap_or(first)
    }

    /// Option `index` as a click picks it: on a shared row the option in view stays, else the row
    /// starts on its entry. An index past the options picks nothing.
    pub(crate) fn pick(&mut self, index: usize) {
        if index >= self.options.len() {
            return;
        }
        let (first, last) = self.row_of(index);
        if !(first..=last).contains(&self.picked) {
            self.picked = self.entry(index);
        }
    }

    /// The row above or below the picked one.
    pub(crate) fn step_row(&mut self, down: bool) {
        let (first, last) = self.row_of(self.picked);
        let next = if down {
            Some(last + 1).filter(|&i| i < self.options.len())
        } else {
            first.checked_sub(1)
        };
        if let Some(next) = next {
            self.picked = self.entry(next);
        }
    }

    /// The option beside the picked one in its row, when it shares a row; `false` when it does not.
    pub(crate) fn step_within(&mut self, right: bool) -> bool {
        let (first, last) = self.row_of(self.picked);
        if first == last && self.options[self.picked].row.is_none() {
            return false;
        }
        self.picked = if right {
            (self.picked + 1).min(last)
        } else {
            self.picked.saturating_sub(1).max(first)
        };
        true
    }

    /// Several options on in the picked one's row, for a long one; `false` when it shares none.
    pub(crate) fn leap_within(&mut self, right: bool) -> bool {
        (0..LEAP).fold(false, |_, _| self.step_within(right))
    }

    /// Whether the picked option shares a row, so the left and right arrows move within it.
    pub(crate) fn in_row(&self) -> bool {
        self.options[self.picked].row.is_some()
    }
}

/// A titled block of lines on the welcome or the last page. Text in backticks is drawn as a
/// command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    pub title: String,
    pub lines: Vec<String>,
}

/// The first page of a new install: the logo where it fits, and what was installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Welcome {
    pub sections: Vec<Section>,
    /// `TERM`, or empty, so the logo is drawn only where its characters show.
    pub term: String,
    /// The locale that names the character set, or empty.
    pub locale: String,
}

/// Where the person is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Welcome,
    /// The choice at this index.
    Choice(usize),
    /// Every pick, and what saving would write.
    Review,
    /// What was saved, and what to do next.
    Done,
}

/// The pages and the picks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Form {
    pub choices: Vec<Choice>,
    page: Page,
    welcome: Option<Welcome>,
    done: Vec<Section>,
}

/// What a key asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Move {
    /// The option above, on a choice's page.
    Up,
    /// The option below, on a choice's page.
    Down,
    /// The next page; on the review page, save.
    Next,
    /// The page before.
    Back,
    /// The option to the left in a shared row; elsewhere the page before.
    Left,
    /// The option to the right in a shared row; elsewhere the next page.
    Right,
    /// Several options to the left or the right in a shared row; elsewhere nothing.
    Less,
    More,
    /// This choice back to its recommended option; on the review page, every choice.
    Recommended,
    /// The option at this index on the open choice's page, as a click picks it; on a shared row,
    /// the option in view stays.
    Pick(usize),
    /// This page, as a click on its name goes there. The last page is reached only by saving.
    Go(Page),
    Leave,
}

/// What follows a move.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Stay,
    /// Save the picks, then show what was saved with [`Form::saved`].
    Save,
    /// Left before saving: nothing is written.
    Leave,
    /// Closed after saving.
    Close,
    /// Closed after saving, to open the live view.
    Open,
}

impl Form {
    /// A form over `choices`, on the first choice's page. A choice with no options, or with an
    /// index past its options, is a caller's mistake, so it is dropped rather than drawn wrong.
    pub fn new(choices: Vec<Choice>) -> Self {
        let choices: Vec<Choice> = choices
            .into_iter()
            .filter(|c| c.recommended < c.options.len() && c.picked < c.options.len())
            .collect();
        let page = if choices.is_empty() {
            Page::Review
        } else {
            Page::Choice(0)
        };
        Self {
            choices,
            page,
            welcome: None,
            done: Vec::new(),
        }
    }

    /// The same form, opening on a welcome page.
    pub fn welcoming(mut self, welcome: Welcome) -> Self {
        self.welcome = Some(welcome);
        self.page = Page::Welcome;
        self
    }

    pub fn page(&self) -> Page {
        self.page
    }

    /// Whether the picked option shares a row, so the left and right arrows move within it.
    pub fn in_row(&self) -> bool {
        match self.page {
            Page::Choice(at) => self.choices[at].in_row(),
            _ => false,
        }
    }

    pub fn welcome(&self) -> Option<&Welcome> {
        self.welcome.as_ref()
    }

    pub fn done(&self) -> &[Section] {
        &self.done
    }

    /// The theme that the theme choice has picked, if there is one and it names a theme.
    pub fn scheme(&self) -> Option<Scheme> {
        self.choices
            .iter()
            .find(|c| c.theme)
            .and_then(|c| Scheme::named(c.picked_label()))
    }

    /// Shows what was saved, after [`Step::Save`].
    pub fn saved(&mut self, done: Vec<Section>) {
        self.done = done;
        self.page = Page::Done;
    }

    /// The one move function: every change of the form goes through it.
    pub fn step(&mut self, asked: Move) -> Step {
        match (self.page, asked) {
            (Page::Done, Move::Next | Move::Right) => return Step::Open,
            (Page::Done, Move::Leave) => return Step::Close,
            (_, Move::Leave) => return Step::Leave,
            (Page::Review, Move::Next) => return Step::Save,
            (Page::Choice(at), Move::Up | Move::Down) => {
                self.choices[at].step_row(asked == Move::Down);
            }
            (Page::Choice(at), Move::Left | Move::Right)
                if self.choices[at].step_within(asked == Move::Right) => {}
            (Page::Choice(at), Move::Less | Move::More) => {
                self.choices[at].leap_within(asked == Move::More);
            }
            (Page::Choice(at), Move::Recommended) => {
                let choice = &mut self.choices[at];
                choice.picked = choice.recommended;
            }
            (Page::Review, Move::Recommended) => {
                for choice in &mut self.choices {
                    choice.picked = choice.recommended;
                }
            }
            (Page::Choice(at), Move::Pick(index)) => self.choices[at].pick(index),
            (Page::Done, Move::Go(_)) | (_, Move::Go(Page::Done)) => {}
            (_, Move::Go(page)) if self.pages().contains(&page) => self.page = page,
            (_, Move::Next | Move::Right) => self.page = self.after(),
            (_, Move::Back | Move::Left) => self.page = self.before(),
            _ => {}
        }
        Step::Stay
    }

    fn after(&self) -> Page {
        match self.page {
            Page::Welcome if !self.choices.is_empty() => Page::Choice(0),
            Page::Choice(at) if at + 1 < self.choices.len() => Page::Choice(at + 1),
            Page::Welcome | Page::Choice(_) => Page::Review,
            Page::Review | Page::Done => self.page,
        }
    }

    fn before(&self) -> Page {
        let first = if self.welcome.is_some() {
            Page::Welcome
        } else {
            self.page
        };
        match self.page {
            Page::Choice(0) => first,
            Page::Choice(at) => Page::Choice(at - 1),
            Page::Review => match self.choices.len() {
                0 => first,
                n => Page::Choice(n - 1),
            },
            Page::Welcome | Page::Done => self.page,
        }
    }

    /// The pages in order, as the row of steps names them.
    pub(super) fn pages(&self) -> Vec<Page> {
        let welcome = self.welcome.is_some().then_some(Page::Welcome);
        welcome
            .into_iter()
            .chain((0..self.choices.len()).map(Page::Choice))
            .chain([Page::Review, Page::Done])
            .collect()
    }
}
