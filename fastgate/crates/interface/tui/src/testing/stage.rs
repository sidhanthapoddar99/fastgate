//! Plays the view without a terminal: keys as words, the screen as text. What the program would
//! do for a key, such as reading a log, happens at once.

use super::story;
use crate::LogText;
use crate::app::{App, Ask, Clock, Effect, Msg, RunsOf, Start, Work};
use crate::copy::Takes;
use crate::projects::{Answer, Errand};
use crate::shell;
use crate::theme::{Scheme, Theme};
use fastgate_status::{Part, Status};
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::path::PathBuf;

pub(crate) struct Stage {
    /// A screen of another size is a change of size first, as at a terminal.
    app: RefCell<App>,
    logs: BTreeMap<PathBuf, LogText>,
    clock: Clock,
    /// Every effect so far.
    pub(crate) did: Vec<Effect>,
    /// Keeps logs back until [`Stage::answer`], as a slow disk does.
    pub(crate) slow: bool,
    /// Lists no project's runs when one is picked, as before the reader's next document.
    pub(crate) slow_runs: bool,
    /// What the program answers an export with, in order: a step and the zip, unless a test
    /// says otherwise.
    pub(crate) exports: Vec<crate::export::ExportMove>,
    kept: Vec<(u64, PathBuf)>,
    /// What `fastgate analyze` and `fastgate improve` say.
    pub(crate) analyses: super::analyses::Runs,
    /// Keeps their answers back until [`Stage::answer_analysis`], as a large store does.
    pub(crate) slow_analysis: bool,
    asked: Vec<crate::analysis::Ask>,
    /// Setup's choices as the program would read them, with every pick saved so far.
    setup: Vec<crate::setup::Choice>,
    /// Every setting as the program would read it, with every change saved so far.
    pub(crate) settings: crate::catalogue::Catalogue,
    /// What the program answers about a newer fastgate.
    pub(crate) updates: super::Answers,
    /// The projects the program keeps, and removes.
    pub(crate) projects: super::projects::Machine,
    /// The last document as given, with every project's runs, so a pick of a project lists its
    /// runs as the reader would.
    whole: Option<Status>,
}

impl Stage {
    /// Without colour, with the logs of the story's two runs that failed in `api`.
    pub(crate) fn new(doc: Status) -> Self {
        let mut stage = Self::reading();
        stage.document(doc);
        stage
    }

    /// A start before anything was read.
    pub(crate) fn reading() -> Self {
        let app = App::new(Start {
            theme: Theme::plain(Scheme::Violet),
            takes: Takes::Maybe,
            home: Some(story::HOME.into()),
            size: (120, 40),
            note: None,
        });
        let mut stage = Self {
            app: RefCell::new(app),
            logs: story::logs().into_iter().collect(),
            clock: Clock {
                wall_ms: story::NOW as u64,
                steady_ms: 0,
            },
            did: Vec::new(),
            slow: false,
            slow_runs: false,
            exports: super::story::export_answers(),
            kept: Vec::new(),
            analyses: super::analyses::Runs::default(),
            slow_analysis: false,
            asked: Vec::new(),
            setup: super::choices::all(),
            settings: super::catalogue::story(),
            updates: super::Answers::default(),
            projects: super::projects::machine(),
            whole: None,
        };
        stage.wait(0);
        // The view starts in the menu. Most tests are about a page, so the stage goes into it; a
        // test of the menu presses `esc` first.
        stage.press("enter");
        stage
    }

    /// The choices, the theme's on the theme the view shows, as the program reads it from its
    /// file.
    fn read_setup(&self) -> Vec<crate::setup::Choice> {
        let scheme = self.app.borrow().theme.scheme;
        let mut read = self.setup.clone();
        for choice in read.iter_mut().filter(|c| c.theme) {
            let at = choice.options.iter().position(|o| o.label == scheme.name());
            choice.picked = at.unwrap_or(choice.picked);
        }
        read
    }

    /// Keeps the pick, and names the file only when it changed, as the program does.
    fn save_setup(&mut self, key: &str, picked: usize) -> Vec<String> {
        let Some(choice) = self.setup.iter_mut().find(|c| c.key == key) else {
            return Vec::new();
        };
        let changed = choice.picked != picked;
        choice.picked = picked;
        // The program keeps the theme in the view's own file.
        let file = match choice.theme {
            true => format!("{}/.fastgate/tui.toml", story::HOME),
            false => super::choices::FILE.to_owned(),
        };
        changed.then_some(file).into_iter().collect()
    }

    /// Every one of these settings and choices on its default, as the program does it.
    fn take_advice(&mut self, keys: &[String]) -> Option<String> {
        for choice in self.setup.iter_mut().filter(|c| keys.contains(&c.key)) {
            choice.picked = choice.recommended;
        }
        for key in keys {
            let remove = crate::catalogue::Change::Remove;
            let global = crate::catalogue::Layer::Global;
            drop(super::catalogue::save(
                &mut self.settings,
                global,
                key,
                remove,
            ));
        }
        Some(super::choices::FILE.to_owned())
    }

    pub(crate) fn theme(self, theme: Theme) -> Self {
        self.app.borrow_mut().theme = theme;
        self
    }

    /// At a terminal that takes copies this way.
    pub(crate) fn takes(self, takes: Takes) -> Self {
        self.app.borrow_mut().takes = takes;
        self
    }

    /// Both clocks go on, and nothing comes meanwhile.
    pub(crate) fn wait(&mut self, ms: u64) {
        self.clock.wall_ms += ms;
        self.clock.steady_ms += ms;
        self.send(Msg::Tick(self.clock));
        self.send(Msg::Idle);
    }

    /// Someone set the wall clock.
    pub(crate) fn set_clock(&mut self, by_ms: i64) {
        self.clock.wall_ms = self.clock.wall_ms.saturating_add_signed(by_ms);
        self.send(Msg::Tick(self.clock));
    }

    pub(crate) fn document(&mut self, doc: Status) {
        self.give(doc, false);
    }

    /// The first document of a start.
    pub(crate) fn first(&mut self, doc: Status) {
        self.give(doc, true);
    }

    /// The document as the reader gives it: with the runs of the project the view asked for.
    fn give(&mut self, doc: Status, first: bool) {
        self.whole = Some(doc.clone());
        let doc = Box::new(self.as_read(doc));
        self.send(Msg::Document { doc, first });
    }

    pub(crate) fn send(&mut self, msg: Msg) {
        let effects = self.app.get_mut().take(msg);
        for effect in effects {
            match &effect {
                Effect::ReadLog { ticket, path } if self.slow => {
                    self.kept.push((*ticket, path.clone()));
                }
                Effect::ReadLog { ticket, path } => self.read(*ticket, &path.clone()),
                Effect::Work(Work::ReadSetup) => {
                    let read = self.read_setup();
                    self.send(Msg::Offered(Ok(read)));
                }
                Effect::Work(Work::SaveSetup { key, picked }) => {
                    let saved = self.save_setup(key, *picked);
                    self.saved(Msg::SetupSaved {
                        key: key.clone(),
                        picked: *picked,
                        saved: Ok(saved),
                    });
                }
                Effect::Work(Work::TakeAdvice(keys)) => {
                    let saved = Ok(self.take_advice(keys));
                    self.saved(Msg::AdviceTaken {
                        keys: keys.clone(),
                        saved,
                    });
                }
                Effect::Work(Work::ReadIntegrations) => {
                    self.send(Msg::Integrations(super::catalogue::integrations()));
                }
                Effect::Work(Work::ReadSettings) => {
                    let read = self.settings.clone();
                    self.send(Msg::Catalogue(Ok(read)));
                }
                Effect::Work(Work::SaveSetting { layer, key, change }) => {
                    let saved =
                        super::catalogue::save(&mut self.settings, *layer, key, change.clone());
                    self.saved(Msg::SettingSaved {
                        layer: *layer,
                        key: key.clone(),
                        saved,
                    });
                }
                Effect::Updates(errand) => {
                    if let Some(answer) = self.updates.to(*errand) {
                        self.send(Msg::Updates(answer));
                    }
                }
                Effect::Work(Work::ReadConfigFile(path)) => {
                    let read = super::catalogue::text(path);
                    let path = path.clone();
                    self.send(Msg::ConfigFile { path, read });
                }
                Effect::Ask(Ask::RunsOf(_) | Ask::RunsWindow(_)) if self.slow_runs => {}
                Effect::Ask(Ask::RunsOf(_) | Ask::RunsWindow(_)) => {
                    if let Some(whole) = self.whole.clone() {
                        let doc = Box::new(self.as_read(whole));
                        self.send(Msg::Document { doc, first: false });
                    }
                }
                Effect::Projects(errand) => self.project_errand(errand.clone()),
                Effect::Analyse(ask) if self.slow_analysis => self.asked.push(ask.clone()),
                Effect::Analyse(ask) => {
                    let (ask, read) = (ask.clone(), self.analyses.answer(ask));
                    self.send(Msg::Analysed { ask, read });
                }
                Effect::Export => {
                    for answer in self.exports.clone() {
                        self.send(Msg::Export(answer));
                    }
                }
                Effect::Work(Work::Mark {
                    project,
                    key,
                    status,
                }) => self.mark(project, key, status),
                Effect::Work(Work::SaveTheme(_)) => {
                    let file = format!("{}/.fastgate/tui.toml", story::HOME);
                    self.saved(Msg::ThemeSaved(Ok(file)));
                }
                _ => {}
            }
            self.did.push(effect);
        }
    }

    fn project_errand(&mut self, errand: Errand) {
        let answers = match errand {
            Errand::Read => {
                let read = self.projects.list(false);
                let last = read.is_err();
                let first = Answer::List { read, last };
                let measured = Answer::List {
                    read: self.projects.list(true),
                    last: true,
                };
                std::iter::once(first)
                    .chain((!last).then_some(measured))
                    .collect()
            }
            Errand::Preview(asked) => {
                let read = self.projects.preview(&asked);
                vec![Answer::Preview { asked, read }]
            }
            Errand::Remove(shown) => vec![Answer::Removed(self.projects.remove(&shown))],
        };
        for answer in answers {
            self.send(Msg::Projects(answer));
        }
    }

    /// The answer to a save, as the program gives it.
    fn saved(&mut self, answer: Msg) {
        self.send(Msg::Saved(Box::new(answer)));
    }

    /// As the program sets a status: the store's row changes, and the next document carries it.
    fn mark(&mut self, project: &str, key: &str, status: &str) {
        let mut doc = self.whole.clone().expect("a document");
        let Some(fastgate_status::Part::Read(stored)) = &mut doc.insights else {
            return self.saved(Msg::Marked {
                status: status.to_owned(),
                saved: Err("the suggestions were not read".into()),
            });
        };
        let mut all = stored.projects.iter_mut().filter(|p| p.project == project);
        let found = all.find_map(|p| p.tracked.iter_mut().find(|t| t.key == key));
        let saved = found.map(|tracked| {
            tracked.status = status.to_owned();
            tracked.set = Some(fastgate_status::StatusSet {
                by: "person".into(),
                at_ms: doc.at_ms,
                fastgate: Some(doc.fastgate.clone()),
            });
            tracked.id.clone()
        });
        let saved = saved.ok_or_else(|| "fastgate no longer tracks this suggestion".to_owned());
        let done = saved.is_ok();
        self.saved(Msg::Marked {
            status: status.to_owned(),
            saved,
        });
        if done {
            self.document(doc);
        }
    }

    fn read(&mut self, ticket: u64, path: &PathBuf) {
        let log = self.logs.get(path).cloned();
        let read = log.map(crate::app::log::Log::new);
        let read = read.ok_or_else(|| "This log is no longer on disk.".to_owned());
        self.send(Msg::Log { ticket, read });
    }

    /// The logs that were kept back come, the first asked first.
    pub(crate) fn answer(&mut self) {
        for (ticket, path) in std::mem::take(&mut self.kept) {
            self.read(ticket, &path);
        }
    }

    /// The answers about many runs that were kept back come.
    pub(crate) fn answer_analysis(&mut self) {
        for ask in std::mem::take(&mut self.asked) {
            let read = self.analyses.answer(&ask);
            self.send(Msg::Analysed { ask, read });
        }
    }

    /// Words name keys: `down`, `enter`, `esc`, `ctrl+w`. Any other word is typed letter by
    /// letter, so `/ api enter` finds `api`.
    pub(crate) fn press(&mut self, keys: &str) {
        for word in keys.split_whitespace() {
            if let Some(code) = named(word) {
                self.key(code, KeyModifiers::NONE);
            } else if let Some(letter) = word.strip_prefix("ctrl+") {
                for c in letter.chars() {
                    self.key(KeyCode::Char(c), KeyModifiers::CONTROL);
                }
            } else {
                for c in word.chars() {
                    self.key(KeyCode::Char(c), KeyModifiers::NONE);
                }
            }
        }
    }

    pub(crate) fn key(&mut self, code: KeyCode, modifiers: KeyModifiers) {
        self.send(Msg::Key(KeyEvent::new(code, modifiers)));
    }

    /// A click, or a turn of the wheel, at a cell of the screen.
    pub(crate) fn mouse(&mut self, kind: MouseEventKind, (column, row): (u16, u16)) {
        let modifiers = KeyModifiers::NONE;
        self.send(Msg::Mouse(MouseEvent {
            kind,
            column,
            row,
            modifiers,
        }));
    }

    /// The screen as text, without the spaces at the end of each line.
    pub(crate) fn screen(&self, width: u16, height: u16) -> String {
        let buffer = self.styled(width, height);
        let row = |y: u16| -> String {
            let mut skip = 0;
            let mut text = String::new();
            for x in 0..width {
                // The second cell of a wide sign is not a sign of its own.
                if skip > 0 {
                    skip -= 1;
                    continue;
                }
                let symbol = buffer[(x, y)].symbol();
                skip = crate::fmt::cells(symbol).saturating_sub(1);
                text.push_str(symbol);
            }
            text.trim_end().to_owned() + "\n"
        };
        (0..height).map(row).collect()
    }

    /// The screen, and under it the same one after each step of the box of details to its end, so
    /// every part of a run is on one of them. The box is at its top again afterwards.
    pub(crate) fn screens(&mut self, width: u16, height: u16) -> String {
        const PAGES: usize = 12;
        let mut told = self.screen(width, height);
        for _ in 0..PAGES {
            self.press("J");
            told.push_str(&self.screen(width, height));
        }
        self.press(&"K ".repeat(PAGES));
        told
    }

    pub(crate) fn styled(&self, width: u16, height: u16) -> Buffer {
        let mut app = self.app.borrow_mut();
        if app.size != (width, height) {
            app.take(Msg::Resized(width, height));
        }
        let mut buffer = Buffer::empty(Rect::new(0, 0, width, height));
        shell::draw(&app, &mut buffer);
        buffer
    }

    pub(crate) fn app(&mut self) -> &mut App {
        self.app.get_mut()
    }
}

fn named(word: &str) -> Option<KeyCode> {
    Some(match word {
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "enter" => KeyCode::Enter,
        "esc" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "backtab" => KeyCode::BackTab,
        "pgup" => KeyCode::PageUp,
        "pgdn" => KeyCode::PageDown,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "backspace" => KeyCode::Backspace,
        "space" => KeyCode::Char(' '),
        _ => return None,
    })
}

/// The document with the runs of `of` alone, as the reader lists them when the view asks for one
/// project.
impl Stage {
    /// `whole` as the reader would give it now: the runs of the project the view lists, and the
    /// window of the list of runs it last asked for.
    fn as_read(&self, whole: Status) -> Status {
        let app = self.app.borrow();
        let listed = listed_of(whole.clone(), app.runs_of.clone());
        super::window::windowed(listed, &whole, app.runs_asked.as_ref())
    }
}

fn listed_of(mut doc: Status, of: RunsOf) -> Status {
    if let Some(Part::Read(c)) = &mut doc.commands {
        if let Some(project) = &of.project {
            c.runs.retain(|r| &r.project == project);
        }
        c.runs.retain(|r| !of.without.contains(&r.project));
        if let Ok(limit @ 1..) = usize::try_from(c.listed.limit) {
            c.runs.truncate(limit);
        }
        c.listed.project = of.project;
        c.listed.without = of.without;
    }
    doc
}
