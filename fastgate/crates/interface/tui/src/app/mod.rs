//! The view's state, and the one function that changes it. It does no I/O and reads no clock:
//! each message says what happened, and each effect says what the program must do. So everything
//! a person can do runs in a test without a terminal.

pub(crate) mod act;
mod back;
pub(crate) mod keys;
pub(crate) mod listing;
pub(crate) mod log;
mod message;
pub(crate) mod mode;
pub(crate) mod opened;
mod shown;
pub(crate) mod trail;

use crate::analysis::Analyses;
use crate::came::{self, Came};
use crate::copy::Takes;
use crate::cx::{Cx, Facts};
use crate::model::aside::Left;
use crate::model::scope::Scope;
use crate::model::temporary;
use crate::pages::said::Tip;
use crate::pages::{Page, RowKey};
use crate::shell::layout;
use crate::theme::Theme;
use crate::updates::UpgradeMove;
use fastgate_status::{Commands, RunsWanted, Status};
use keys::Where;
use log::{Log, LogMove};
pub(crate) use message::{Ask, Clock, Effect, Msg, Notice, Work, is_move};
use mode::{Mode, SettingPage};
use ratatui::crossterm::event::KeyEvent;
use ratatui::layout::Position;
pub(crate) use shown::Shown;
use std::collections::BTreeSet;
use trail::{Levels, PageState, Place};

/// Why the rows must be worked out again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Need {
    Nothing,
    /// What is listed changed by itself.
    Document,
    /// The person changed what is listed.
    Person,
}

/// What the view learns of its terminal and its person before it opens.
pub(crate) struct Start {
    pub(crate) theme: Theme,
    pub(crate) takes: Takes,
    pub(crate) home: Option<String>,
    pub(crate) size: (u16, u16),
    pub(crate) note: Option<String>,
}

/// The document in view.
pub(crate) struct Held {
    doc: Box<Status>,
    /// The large parts of `doc` as they came.
    came: Came,
    facts: Facts,
    /// By the steady clock, so a wall clock that is set cannot make it look old or fresh.
    came_ms: u64,
}

impl Held {
    /// The document with every row in its place, and its large parts as they came.
    fn whole(&mut self) -> (&Came, &mut Status) {
        self.facts.bring_back(&mut self.doc);
        (&self.came, &mut *self.doc)
    }
}

/// No new document for this long is late. One normal read can take more than two seconds.
const LATE_MS: u64 = 5_000;

pub(crate) struct App {
    held: Option<Held>,
    pub(crate) mode: Mode,
    pub(crate) page: Page,
    pub(crate) scope: Scope,
    pages: [Levels; Page::ALL.len()],
    /// The project last opened, which a list of projects leads with.
    last: Option<String>,
    /// The page opened before it was known how many projects there are, so whether it opens in the
    /// only one is still to be settled.
    unsettled: bool,
    /// The open project's runs are still being read, so its page chooses no row yet.
    unread: bool,
    /// The run a person asked for from another page, until its project's runs are read.
    linked: Option<RowKey>,
    pub(crate) trail: Vec<Place>,
    pub(crate) notice: Option<Notice>,
    pub(crate) theme: Theme,
    pub(crate) size: (u16, u16),
    pub(crate) clock: Clock,
    pub(crate) shown: Option<Shown>,
    pub(crate) takes: Takes,
    home: Option<String>,
    /// The last log asked for.
    tickets: u64,
    /// The runs the reader was last asked for beside the newest of every project.
    pub(crate) runs_wanted: RunsWanted,
    /// The window of the list of runs last asked for, while the Runs page shows.
    pub(crate) runs_asked: Option<fastgate_status::RunsAsk>,
    /// Whether the reader reads the slowest cases now, and the sums of each day.
    cases_asked: bool,
    activity_asked: bool,
    /// End was pressed past the runs read: the bottom is asked for, and its last row is selected
    /// when it comes.
    pub(crate) runs_end: bool,
    /// What setup offers, read when Setup is first shown and again after each save.
    pub(crate) offered: crate::cx::Offered,
    pub(crate) catalogue: crate::cx::Catalogued,
    pub(crate) agents: crate::cx::Agents,
    pub(crate) upgrade: crate::updates::Upgrade,
    pub(crate) export: crate::export::Export,
    pub(crate) projects: crate::projects::Projects,
    /// What `fastgate analyze` and `fastgate improve` said to the pages about many runs.
    pub(crate) analyses: Analyses,
    /// How many choices of the person are being saved.
    pub(crate) saving: usize,
    /// When the last key, click or move of the mouse came, by the steady clock.
    touched_ms: u64,
    /// What is still to be put back as it was in the view before.
    back: Option<back::Back>,
    /// The place that a later view would open, as it was kept last.
    kept: String,
    /// Where the mouse is, until a key is pressed, and what stood under it when it came there.
    mouse_at: Option<Position>,
    tip: Option<Tip>,
    need: Need,
    dirty: bool,
}

impl App {
    pub(crate) fn new(start: Start) -> Self {
        let mut app = Self {
            held: None,
            mode: Mode::Menu,
            page: Page::Now,
            scope: Scope::default(),
            pages: Default::default(),
            last: None,
            unsettled: true,
            unread: false,
            linked: None,
            trail: Vec::new(),
            notice: start.note.map(Notice::Failed),
            theme: start.theme,
            size: start.size,
            clock: Clock::default(),
            shown: None,
            takes: start.takes,
            home: start.home,
            tickets: 0,
            runs_wanted: RunsWanted::default(),
            runs_asked: None,
            cases_asked: false,
            activity_asked: false,
            runs_end: false,
            offered: crate::cx::Offered::NotAsked,
            catalogue: crate::cx::Catalogued::NotAsked,
            agents: crate::cx::Agents::NotAsked,
            upgrade: crate::updates::Upgrade::NotAsked,
            export: crate::export::Export::NotStarted,
            projects: crate::projects::Projects::default(),
            analyses: Analyses::default(),
            saving: 0,
            touched_ms: 0,
            back: None,
            kept: String::new(),
            mouse_at: None,
            tip: None,
            need: Need::Nothing,
            dirty: true,
        };
        // A view that nobody touched keeps nothing, so the place of the one before stays.
        app.kept = app.resting_place();
        app
    }

    /// Takes one message. It gives back what the program must do.
    pub(crate) fn take(&mut self, msg: Msg) -> Vec<Effect> {
        let page = self.page;
        // A move of the mouse changes the screen only where it starts or ends a hover, and a look
        // at the program's place only where it finds something new.
        let quiet = matches!(
            msg,
            Msg::Tick(_) | Msg::Idle | Msg::Updates(UpgradeMove::Replaced(_))
        );
        let still = quiet || message::is_move(&msg);
        self.dirty |= !still;
        let person = matches!(msg, Msg::Key(_) | Msg::Mouse(_));
        if person {
            self.touched_ms = self.clock.steady_ms;
        }
        let waited = self.back.is_some();
        let whole = matches!(msg, Msg::Document { first: false, .. });
        let mut effects = Vec::new();
        match msg {
            Msg::Key(key) => effects = self.key(key),
            Msg::Mouse(_) if matches!(self.notice, Some(Notice::ClearRam)) => {}
            Msg::Mouse(event) if message::is_move_event(event) => self.hover(event),
            Msg::Mouse(event) => {
                self.notice = None;
                self.wait_no_longer();
                effects = self.mouse(event);
            }
            Msg::Resized(width, height) => self.resize((width, height)),
            Msg::Tick(clock) => {
                // The clock on the screen shows seconds.
                self.dirty |= clock.wall_ms / 1000 != self.clock.wall_ms / 1000;
                self.clock = clock;
            }
            Msg::Idle => effects = self.restart_in_a_pause(),
            Msg::Document { doc, first } => self.document(doc, first),
            Msg::Log { ticket, read } => self.log(ticket, read),
            Msg::Saved(answer) => {
                self.saving = self.saving.saturating_sub(1);
                return self.take(*answer);
            }
            Msg::RamCleared(result) => {
                self.notice = Some(match result {
                    Ok(n) => Notice::Said(format!(
                        "Freed {} of RAM from idle Rust builds.",
                        fastgate_base::format::bytes(n)
                    )),
                    Err(why) => Notice::Failed(format!("Could not clear idle builds: {why}")),
                });
                effects.push(Effect::Ask(Ask::Refresh));
            }
            Msg::ThemeSaved(saved) => self.notice = Some(self.saved(saved)),
            Msg::Marked { status, saved } => effects = self.marked(&status, saved),
            Msg::ListsNotAsked(why) => {
                self.notice = Some(Notice::Failed(format!("The lists are not read: {why}")));
            }
            Msg::Offered(read) => self.offered_read(read),
            Msg::Catalogue(read) => self.catalogue_read(read),
            Msg::ConfigFile { path, read } => self.config_file_read(&path, read),
            Msg::Updates(step) => self.updates_came(step),
            Msg::NotRestarted(why) => self.not_restarted(&why),
            Msg::RanHere { command, ended } => effects = self.ran_here(&command, ended),
            Msg::CameBack(said) => self.come_back(&said),
            Msg::Export(step) => self.export_came(step),
            Msg::Projects(answer) => effects = self.projects_came(answer),
            Msg::Analysed { ask, read } => {
                self.analyses.came(ask, read);
                self.need = Need::Document;
            }
            Msg::Integrations(read) => {
                self.agents = crate::cx::Agents::Read(read);
                self.need = Need::Document;
            }
            Msg::SettingSaved { layer, key, saved } => {
                effects = self.setting_saved(layer, &key, saved);
            }
            Msg::AdviceTaken { keys, saved } => {
                effects = self.advice_taken(&keys, saved);
            }
            Msg::SetupSaved { key, picked, saved } => {
                effects = self.setup_saved(&key, picked, saved);
            }
        }
        self.follow(page, &mut effects);
        effects.extend(self.put_back(whole));
        if !still {
            effects.extend(self.keep_place(person, waited));
        }
        self.count_saves(&effects);
        effects
    }

    pub(crate) fn count_saves(&mut self, effects: &[Effect]) {
        self.saving += effects.iter().filter(|effect| effect.saves()).count();
    }

    fn resize(&mut self, size: (u16, u16)) {
        let widths = |size| layout::widths_of(size, self.page, self.scope.opened());
        if widths(size) != widths(self.size) {
            self.need = Need::Person;
        }
        self.size = size;
    }

    /// Whether the screen differs from the last one drawn. Asking takes the answer.
    pub(crate) fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    fn key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if matches!(self.notice.take(), Some(Notice::ClearRam)) {
            if matches!(
                key.code,
                ratatui::crossterm::event::KeyCode::Char('y' | 'Y')
            ) {
                self.notice = Some(Notice::Said("Clearing idle builds…".into()));
                return vec![Effect::Work(Work::ClearRam)];
            }
            return Vec::new();
        }
        self.mouse_at = None;
        self.wait_no_longer();
        keys::act(self.place(), key).map_or_else(Vec::new, |act| self.act(act))
    }

    /// What has the keys now.
    pub(crate) fn place(&self) -> Where {
        match self.mode {
            _ if !layout::fits(self.size) => Where::Small,
            Mode::Menu => Where::Menu,
            Mode::Page => Where::Page,
            Mode::Opened(_) => Where::Opened,
            Mode::Explaining { .. } => Where::Help,
            // A setting's text field takes every letter while it has the keys.
            Mode::Setting(SettingPage::Editor(ref editor)) if editor.typing => Where::Typing,
            Mode::Setting(_) => Where::Setting,
            Mode::Finding | Mode::FindingInLog(_) | Mode::Picking(_) | Mode::Reasoning(_) => {
                Where::Typing
            }
        }
    }

    /// The first one of a start still waits for the machine and the queue, so it never takes the
    /// place of another.
    fn document(&mut self, mut doc: Box<Status>, first: bool) {
        if first && self.held.is_some() {
            return;
        }
        let mut before = self.held.take();
        let came = came::settle(&mut doc, before.as_mut().map(Held::whole));
        self.held = Some(Held {
            facts: Facts::of(&doc, self.home.as_deref()),
            doc,
            came,
            came_ms: self.clock.steady_ms,
        });
        self.need = Need::Document;
        self.leave_out();
        self.settle_depth();
    }

    /// Takes out of the document what the toggles hide now, and puts back what they hide no more.
    /// A project that a person named or whose folder is in view is never hidden.
    pub(crate) fn leave_out(&mut self) {
        let Some(held) = &mut self.held else {
            return;
        };
        let (scope, here) = (&self.scope, &held.facts.here);
        let named = |id: &&String| here.as_ref() == Some(id) || scope.project() == Some(id);
        let hidden = temporary(&held.doc).iter().filter(|id| !named(id));
        let left = Left {
            narrowed: scope.narrowed || !self.page.leaves_out_narrowed(),
            projects: match scope.temporary {
                true => BTreeSet::new(),
                false => hidden.cloned().collect(),
            },
        };
        if held.facts.leave_out(&mut held.doc, left) && self.need == Need::Nothing {
            self.need = Need::Person;
        }
    }

    fn log(&mut self, ticket: u64, read: Result<Log, String>) {
        if let Some(opened) = self.mode.opened_mut() {
            let waited = opened.log.read().is_none();
            opened.log.advance(LogMove::Came { ticket, read });
            if waited && opened.log.read().is_some() {
                opened.land();
            }
        }
    }

    pub(crate) fn saved(&self, saved: Result<String, String>) -> Notice {
        let theme = self.theme.scheme.name();
        match saved {
            Err(why) => Notice::Failed(format!("The theme is not saved: {why}")),
            Ok(_) if self.theme.is_plain() => Notice::Said(format!(
                "{theme} is saved. It does not show here, because NO_COLOR is set."
            )),
            Ok(file) => {
                let file = self
                    .cx()
                    .map_or(file.clone(), |cx| cx.facts.names.path(&file));
                Notice::Said(format!("{theme} is saved in {file}."))
            }
        }
    }

    pub(crate) fn say(&mut self, what: &str) {
        self.notice = Some(Notice::Said(what.to_owned()));
    }

    /// What a page may read now. `None` until the first document.
    pub(crate) fn cx(&self) -> Option<Cx<'_>> {
        let held = self.held.as_ref()?;
        let at_ms = held.doc.at_ms;
        let (width, list, page, wide) =
            layout::widths_of(self.size, self.page, self.scope.opened());
        Some(Cx {
            doc: &held.doc,
            facts: &held.facts,
            scope: &self.scope,
            on: self.page,
            now_ms: match self.late_for() {
                Some(_) => at_ms,
                None => self.clock.wall_ms.max(at_ms),
            },
            theme: &self.theme,
            offered: &self.offered,
            catalogue: &self.catalogue,
            agents: &self.agents,
            projects: &self.projects,
            analyses: &self.analyses,
            export: &self.export,
            upgrade: &self.upgrade,
            width,
            list,
            page,
            wide,
            short: layout::short(self.size),
            runs_asked: self.runs_asked.as_ref(),
        })
    }

    /// What the place under the mouse says now, and that place.
    pub(crate) fn tipped(&self) -> Option<(Position, Tip)> {
        let at = self.mouse_at?;
        Some((at, crate::shell::over::tip::at(self, at)?))
    }

    /// How old a late document is.
    pub(crate) fn late_for(&self) -> Option<u64> {
        let old = self
            .clock
            .steady_ms
            .saturating_sub(self.held.as_ref()?.came_ms);
        (old >= LATE_MS).then_some(old)
    }

    pub(crate) fn state(&self) -> &PageState {
        self.pages[self.page.place()].at(&self.scope.depth)
    }

    fn state_mut(&mut self) -> &mut PageState {
        self.pages[self.page.place()].at_mut(&self.scope.depth)
    }

    fn commands(&self) -> Option<&Commands> {
        self.cx()?.commands().ok()
    }
}
