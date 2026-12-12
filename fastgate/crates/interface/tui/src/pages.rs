//! The pages, in menu order, and the one function each draws with.

mod analytics;
mod config;
mod history;
mod machine;
mod now;
mod queue;
mod remote;
mod settings;
mod timings;

pub(crate) use history::cases as history_cases;
pub(crate) use history::run_at as history_run;
pub(crate) use settings::theme_at as settings_theme;

use crate::app::App;
use ratatui::Frame;
use ratatui::layout::Rect;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Now,
    Queue,
    Machine,
    History,
    Timings,
    Analytics,
    Config,
    Remote,
    Settings,
}

impl Page {
    pub const ALL: [Page; 9] = [
        Self::Now,
        Self::Queue,
        Self::Machine,
        Self::History,
        Self::Timings,
        Self::Analytics,
        Self::Config,
        Self::Remote,
        Self::Settings,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::Now => "Now",
            Self::Queue => "Live queue",
            Self::Machine => "Machine",
            Self::History => "History",
            Self::Timings => "Timings",
            Self::Analytics => "Analytics",
            Self::Config => "Config",
            Self::Remote => "Remote hosts",
            Self::Settings => "Settings",
        }
    }

    /// One line under the title.
    pub fn blurb(self) -> &'static str {
        match self {
            Self::Now => "what runs and what waits, against its usual time",
            Self::Queue => "every lease and ticket, its grant and why it waits",
            Self::Machine => "CPU, memory and pressure, and fastgate's share",
            Self::History => "finished runs; Enter opens a run's log and failures",
            Self::Timings => "the slowest targets and cases, and the ones getting slower",
            Self::Analytics => "per project: runs, cache hits, build disk and suggestions",
            Self::Config => "the config in force here, with each value's source",
            Self::Remote => "the hosts fastgate can run on",
            Self::Settings => "what fastgate can use here, and the colour theme",
        }
    }

    /// The digit that opens it.
    pub fn hotkey(self) -> char {
        let at = Self::ALL.iter().position(|p| *p == self).unwrap_or(0);
        char::from_digit(u32::try_from(at + 1).unwrap_or(1), 10).unwrap_or('1')
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    /// The page `step` away, wrapping at both ends.
    pub fn step(self, step: isize) -> Self {
        let n = Self::ALL.len() as isize;
        Self::ALL[(self.index() as isize + step).rem_euclid(n) as usize]
    }

    pub fn draw(self, f: &mut Frame, area: Rect, app: &App) {
        match self {
            Self::Now => now::draw(f, area, app),
            Self::Queue => queue::draw(f, area, app),
            Self::Machine => machine::draw(f, area, app),
            Self::History => history::draw(f, area, app),
            Self::Timings => timings::draw(f, area, app),
            Self::Analytics => analytics::draw(f, area, app),
            Self::Config => config::draw(f, area, app),
            Self::Remote => remote::draw(f, area, app),
            Self::Settings => settings::draw(f, area, app),
        }
    }

    /// How many rows the page lists, for moving the selection.
    pub fn rows(self, app: &App) -> usize {
        match self {
            Self::Now => now::rows(app),
            Self::Queue => queue::rows(app),
            Self::History => history::runs(app).len(),
            Self::Timings => timings::rows(app),
            Self::Analytics => analytics::rows(app),
            Self::Config => config::rows(app),
            Self::Settings => settings::rows(app),
            Self::Machine | Self::Remote => 0,
        }
    }
}
