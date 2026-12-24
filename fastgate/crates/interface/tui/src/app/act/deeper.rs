//! One level deeper, and back: an opened run, a jump to another page, and what Esc undoes.

use crate::app::log::LogMove;
use crate::app::mode::{Mode, SettingPage, Step};
use crate::app::opened::{Opened, What};
use crate::app::trail::{Choice, Place};
use crate::app::{App, Effect, Need, Work};
use crate::pages::{Enter, Page, RowKey};
use fastgate_status::CommandRun;

impl App {
    /// To a page by its digit or by Tab. The person chose to leave, so nothing is left to go
    /// back to.
    pub(super) fn go(&mut self, page: Page) {
        self.step(Step::Leave);
        self.trail.clear();
        if page != self.page {
            self.page = page;
            self.state_mut().choice = Choice::Lead;
            self.state_mut().top = 0;
            self.need = Need::Person;
        }
    }

    pub(super) fn deeper(&mut self) -> Vec<Effect> {
        if matches!(self.mode, Mode::Opened(_)) {
            self.step(Step::Deeper);
            return Vec::new();
        }
        if matches!(self.mode, Mode::Setting(_)) {
            return self.save_pick();
        }
        match self.enter() {
            Enter::Nothing => Vec::new(),
            Enter::Run(id) => self.open_run(&id),
            Enter::Cause { project, key } => self.open_cause(&project, &key),
            Enter::Go {
                page,
                project,
                find,
                row,
            } => {
                self.jump(page, project, find, row);
                Vec::new()
            }
            Enter::Runs { project, why } => {
                self.jump(Page::Runs, Some(project), String::new(), None);
                if let Some(why) = why {
                    self.say(&why);
                }
                Vec::new()
            }
            Enter::Setting => self.open_setting(None),
            Enter::Choose(key) => self.open_setting(Some(&key)),
            Enter::Copy => self.copy(),
            Enter::LeftOut => {
                self.left_out();
                Vec::new()
            }
            Enter::CheckUpdates => self.check_updates(),
            Enter::InstallUpdate => self.install_update(),
            Enter::Export => self.start_export(),
            Enter::ChooseTemporary => {
                self.choose_temporary();
                Vec::new()
            }
            Enter::RemoveProjects => self.preview_removal(),
            Enter::NextTheme => {
                self.theme = self.theme.with(self.theme.scheme.next());
                vec![Effect::Work(Work::SaveTheme(self.theme.scheme))]
            }
        }
    }

    /// A run the document lists, or one of the window of runs the Runs page read.
    pub(in crate::app) fn run_of(&self, id: &str) -> Option<CommandRun> {
        let listed = self.commands().map(|c| c.runs.as_slice());
        let read = self
            .cx()
            .and_then(|cx| crate::pages::runs::window::current(&cx));
        let mut runs = listed.into_iter().chain(read.map(|w| w.runs.as_slice()));
        runs.find_map(|runs| runs.iter().find(|r| r.id == id))
            .cloned()
    }

    pub(super) fn open_run(&mut self, id: &str) -> Vec<Effect> {
        let Some(run) = self.run_of(id) else {
            self.say("This run is no longer in the list.");
            return Vec::new();
        };
        self.open(Opened::new(What::Run(Box::new(run)), None))
    }

    /// The newest run that met the cause, at the place of the cause. When the document lists
    /// that run no more, the cause and its log alone.
    pub(super) fn open_cause(&mut self, project: &str, key: &str) -> Vec<Effect> {
        let Some(c) = self.commands() else {
            return Vec::new();
        };
        let same = |c: &&fastgate_status::FailureCause| c.project == project && c.key == key;
        let Some(cause) = c.causes.iter().find(same).cloned() else {
            self.say("This cause is no longer in the list.");
            return Vec::new();
        };
        let run = c.runs.iter().find(|r| r.id == cause.last_command).cloned();
        let opened = match run {
            Some(run) => {
                let mut opened = Opened::new(What::Run(Box::new(run)), Some(&cause.target));
                opened.failure = opened
                    .failures()
                    .iter()
                    .position(|f| f.location == cause.location && f.cause == cause.cause);
                opened
            }
            None => Opened::new(What::Cause(Box::new(cause)), None),
        };
        self.open(opened)
    }

    pub(in crate::app) fn open(&mut self, mut opened: Opened) -> Vec<Effect> {
        opened.from = self.page;
        self.step(Step::Open(Box::new(opened)));
        self.ask_log()
    }

    /// Asks for the log of the opened target. The ticket tells its answer from an older one.
    pub(super) fn ask_log(&mut self) -> Vec<Effect> {
        self.tickets += 1;
        let ticket = self.tickets;
        let Some(opened) = self.mode.opened_mut() else {
            return Vec::new();
        };
        let (step, effects) = match opened.log_path() {
            Ok(path) => (
                LogMove::Asked { ticket },
                vec![Effect::ReadLog { ticket, path }],
            ),
            Err(why) => (LogMove::NoneKept(why), Vec::new()),
        };
        opened.log.advance(step);
        effects
    }

    pub(super) fn turn_target(&mut self, by: i8) -> Vec<Effect> {
        match self.mode.opened_mut() {
            Some(opened) if opened.targets().len() > 1 => opened.turn(by),
            _ => return Vec::new(),
        }
        self.ask_log()
    }

    /// The run the selected row came from, selected on the Runs page of every project. A run the
    /// page does not list, such as one older than the days shown, is said, never stood in for by
    /// another row.
    pub(super) fn open_linked_run(&mut self) {
        let found = self.cx().zip(self.shown.as_ref()).zip(self.selected());
        let id = found.and_then(|((cx, shown), at)| shown.model.linked_run(&cx, at));
        let Some(id) = id else {
            self.say("This row has no run in the list.");
            return;
        };
        let key = RowKey(format!("run:{id}"));
        self.jump(Page::Runs, None, String::new(), Some(key.clone()));
        self.remake_now();
        let at = self.position().and_then(|at| self.shown.as_ref()?.item(at));
        if at.is_none_or(|item| item.key != key) {
            self.say("Its run is older than the days shown; t shows more.");
        }
    }

    pub(super) fn jump(
        &mut self,
        page: Page,
        project: Option<String>,
        find: String,
        row: Option<RowKey>,
    ) {
        let onto = self.pages[page.place()].clone();
        self.trail.push(Place {
            page: self.page,
            scope: self.scope.clone(),
            onto,
            brought: find.clone(),
        });
        self.page = page;
        self.scope.project = project;
        let state = self.state_mut();
        state.find = find;
        (state.sort, state.top) = (0, 0);
        state.choice = row.map_or(Choice::Lead, |key| Choice::Row { key, at: 0 });
        self.need = Need::Person;
    }

    /// Undoes one thing, the newest first. It never quits.
    pub(super) fn back(&mut self) {
        match &mut self.mode {
            Mode::Finding => {
                self.drop_find();
                self.step(Step::EndFind);
            }
            Mode::FindingInLog(opened) => {
                opened.clear_find();
                self.step(Step::EndFind);
            }
            Mode::Opened(opened) if !opened.find.is_empty() => {
                opened.clear_find();
            }
            Mode::Setting(SettingPage::Editor(editor)) if editor.typing => {
                editor.back();
            }
            Mode::Picking(_) | Mode::Opened(_) | Mode::Setting(_) | Mode::Explaining { .. } => {
                self.step(Step::Close)
            }
            Mode::Page => self.back_on_page(),
            Mode::Menu => self.say("Nothing to go back to. q quits."),
        }
    }

    pub(super) fn back_on_page(&mut self) {
        if self.state().find != self.brought() && !self.state().find.is_empty() {
            self.drop_find();
        } else if let Some(place) = self.trail.pop() {
            *self.state_mut() = place.onto;
            self.page = place.page;
            // How a run is drawn is no part of the place.
            let shape = std::mem::take(&mut self.scope.shape);
            self.scope = place.scope;
            self.scope.shape = shape;
            self.need = Need::Document;
        } else if self.scope.project_on_mut(self.page).take().is_some() {
            self.need = Need::Person;
        } else {
            self.step(Step::Out);
        }
    }

    /// The find text that the last jump brought to this page.
    pub(crate) fn brought(&self) -> &str {
        self.trail.last().map_or("", |place| &place.brought)
    }

    /// Back to the text that came with the jump, or to none.
    pub(super) fn drop_find(&mut self) {
        let brought = self.brought().to_owned();
        self.state_mut().find = brought;
        self.need = Need::Person;
    }
}
