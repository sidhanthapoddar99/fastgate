//! The view's own state: the page, the selection, the theme, the overlay, the project filter and
//! the history search. It holds no numbers of its own; every number comes from the document.

use crate::pages::Page;
use crate::theme::{Scheme, Theme};
use fastgate_status::Status;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::BTreeSet;
use std::path::Path;

/// What the view asks of the program around it. Each one is a command fastgate already has, so
/// the view never gains a second way to change state.
pub trait Actions {
    /// The end of a log file, at most `max` bytes, or why it cannot be read.
    fn log(&self, path: &Path, max: usize) -> Result<String, String>;
    /// Saves the theme in `tui.toml` in fastgate's home, as `fastgate tui theme <name>` does,
    /// and says where.
    fn save_theme(&self, scheme: Scheme) -> Result<String, String>;
}

/// How much of a log the run view reads.
pub(crate) const LOG_BYTES: usize = 64 * 1024;

pub enum Overlay {
    Help,
    Run(RunView),
}

/// One finished run, opened from History.
pub struct RunView {
    pub run: String,
    /// The target whose log shows.
    pub target: usize,
    pub log: Option<Result<String, String>>,
    /// Lines scrolled up from the end of the log.
    pub scroll: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Bad,
}

pub struct App {
    pub status: Option<Status>,
    pub page: Page,
    selected: [usize; Page::ALL.len()],
    pub theme: Theme,
    pub overlay: Option<Overlay>,
    /// Only this project's rows, when set.
    pub filter: Option<String>,
    pub search: String,
    pub searching: bool,
    pub toast: Option<(String, Tone)>,
    /// The clock the view draws ages against, in milliseconds since the Unix epoch.
    pub now_ms: u64,
    /// The reader should read every slow part again.
    pub refresh_asked: bool,
    pub quit: bool,
}

impl App {
    pub fn new(theme: Theme) -> Self {
        Self {
            status: None,
            page: Page::Now,
            selected: [0; Page::ALL.len()],
            theme,
            overlay: None,
            filter: None,
            search: String::new(),
            searching: false,
            toast: None,
            now_ms: 0,
            refresh_asked: false,
            quit: false,
        }
    }

    /// The selected row of the current page, kept inside its rows.
    /// Whether a page that shows the case lists is open, so the reader reads them.
    pub fn shows_cases(&self) -> bool {
        self.page == Page::Timings
    }

    pub fn selected(&self) -> usize {
        let rows = self.page.rows(self);
        self.selected[self.page.index()].min(rows.saturating_sub(1))
    }

    /// Whether a row of `project` shows under the filter.
    pub fn shows(&self, project: &str) -> bool {
        self.filter.as_deref().is_none_or(|f| f == project)
    }

    /// Every project the document names, for the filter.
    pub fn projects(&self) -> Vec<String> {
        let Some(s) = &self.status else {
            return Vec::new();
        };
        let mut all = BTreeSet::new();
        if let Some(q) = s.queue.read() {
            all.extend(q.running.iter().map(|r| r.project.clone()));
            all.extend(q.waiting.iter().map(|w| w.project.clone()));
        }
        if let Some(h) = s.history.read() {
            all.extend(h.runs.iter().map(|r| r.project.clone()));
        }
        if let Some(a) = s.analytics.read() {
            all.extend(a.projects.iter().map(|p| p.project.clone()));
        }
        if let Some(insights) = s.insights.as_ref().and_then(|part| part.read()) {
            all.extend(insights.projects.iter().map(|p| p.project.clone()));
        }
        all.into_iter().collect()
    }

    pub fn on_key(&mut self, key: KeyEvent, actions: &dyn Actions) {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        if self.searching {
            self.on_search_key(key);
            return;
        }
        match &mut self.overlay {
            Some(Overlay::Help) => {
                if matches!(key.code, KeyCode::Esc | KeyCode::Char('?' | 'q')) {
                    self.overlay = None;
                }
                return;
            }
            Some(Overlay::Run(_)) => {
                self.on_run_key(key, actions);
                return;
            }
            None => {}
        }
        self.toast = None;
        match key.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Esc => self.back(),
            KeyCode::Char('?') => self.overlay = Some(Overlay::Help),
            KeyCode::Char(c @ '1'..='9') => {
                let at = c.to_digit(10).unwrap_or(1) as usize - 1;
                self.page = Page::ALL[at.min(Page::ALL.len() - 1)];
            }
            KeyCode::Tab | KeyCode::Right | KeyCode::Char('l') => self.page = self.page.step(1),
            KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h') => {
                self.page = self.page.step(-1);
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_row(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_row(1),
            KeyCode::PageUp => self.move_row(-10),
            KeyCode::PageDown => self.move_row(10),
            KeyCode::Home | KeyCode::Char('g') => self.move_row(-100_000),
            KeyCode::End | KeyCode::Char('G') => self.move_row(100_000),
            KeyCode::Char('r') => {
                self.refresh_asked = true;
                self.toast = Some(("reading everything again".into(), Tone::Good));
            }
            KeyCode::Char('p') => self.next_project(),
            KeyCode::Char('/') if self.page == Page::History => self.searching = true,
            KeyCode::Enter => self.activate(actions),
            _ => {}
        }
    }

    /// Esc on a page: clears the search, else the project filter. It never quits, because most
    /// views use Esc to go back; `q` quits.
    fn back(&mut self) {
        if !self.search.is_empty() {
            self.search.clear();
            self.toast = Some(("search cleared".into(), Tone::Good));
        } else if self.filter.take().is_some() {
            self.toast = Some(("every project".into(), Tone::Good));
        }
    }

    fn move_row(&mut self, by: isize) {
        let rows = self.page.rows(self);
        let at = &mut self.selected[self.page.index()];
        let now = (*at).min(rows.saturating_sub(1)) as isize;
        *at = (now + by).clamp(0, rows.saturating_sub(1) as isize) as usize;
    }

    /// Steps the project filter: every project, then each one in turn.
    fn next_project(&mut self) {
        let projects = self.projects();
        self.filter = match &self.filter {
            None => projects.first().cloned(),
            Some(f) => projects
                .iter()
                .position(|p| p == f)
                .and_then(|i| projects.get(i + 1).cloned()),
        };
        self.selected = [0; Page::ALL.len()];
    }

    fn on_search_key(&mut self, key: KeyEvent) {
        match key.code {
            KeyCode::Enter => self.searching = false,
            KeyCode::Esc => {
                self.searching = false;
                self.search.clear();
            }
            KeyCode::Backspace => {
                self.search.pop();
            }
            KeyCode::Char(c) => self.search.push(c),
            _ => {}
        }
        self.selected[Page::History.index()] = 0;
    }

    fn activate(&mut self, actions: &dyn Actions) {
        let at = self.selected();
        match self.page {
            Page::History => {
                if let Some(run) = crate::pages::history_run(self, at) {
                    let mut view = RunView {
                        run: run.id.clone(),
                        target: 0,
                        log: None,
                        scroll: 0,
                    };
                    view.target = run
                        .targets
                        .iter()
                        .position(|t| t.status == "failed")
                        .unwrap_or(0);
                    self.overlay = Some(Overlay::Run(view));
                    self.load_log(actions);
                }
            }
            Page::Settings => {
                if let Some(scheme) = crate::pages::settings_theme(self, at) {
                    self.theme = Theme::detect(scheme);
                    self.toast = Some(match actions.save_theme(scheme) {
                        Ok(file) => (
                            format!("theme {} saved in {file}", scheme.name()),
                            Tone::Good,
                        ),
                        Err(why) => (format!("theme not saved: {why}"), Tone::Bad),
                    });
                }
            }
            _ => {}
        }
    }

    fn on_run_key(&mut self, key: KeyEvent, actions: &dyn Actions) {
        let Some(Overlay::Run(view)) = &mut self.overlay else {
            return;
        };
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') | KeyCode::Enter => self.overlay = None,
            KeyCode::Up | KeyCode::Char('k') => view.scroll += 1,
            KeyCode::Down | KeyCode::Char('j') => view.scroll = view.scroll.saturating_sub(1),
            KeyCode::PageUp => view.scroll += 20,
            KeyCode::PageDown => view.scroll = view.scroll.saturating_sub(20),
            KeyCode::Left | KeyCode::Char('h') | KeyCode::BackTab => {
                view.target = view.target.saturating_sub(1);
                self.load_log(actions);
            }
            KeyCode::Right | KeyCode::Char('l') | KeyCode::Tab => {
                view.target += 1;
                self.load_log(actions);
            }
            _ => {}
        }
    }

    /// Reads the log of the open run's chosen target.
    fn load_log(&mut self, actions: &dyn Actions) {
        let Some(Overlay::Run(view)) = &self.overlay else {
            return;
        };
        let run = self
            .status
            .as_ref()
            .and_then(|s| s.history.read())
            .and_then(|h| h.runs.iter().find(|r| r.id == view.run));
        let Some(run) = run else {
            return;
        };
        let target = view.target.min(run.targets.len().saturating_sub(1));
        let log = match run.targets.get(target).map(|t| t.log.as_deref()) {
            Some(Some(path)) => actions.log(Path::new(path), LOG_BYTES),
            Some(None) => Err("this target kept no log".into()),
            None => Err("this run has no targets".into()),
        };
        if let Some(Overlay::Run(view)) = &mut self.overlay {
            view.target = target;
            view.scroll = 0;
            view.log = Some(log);
        }
    }
}
