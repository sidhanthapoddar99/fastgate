//! What a key means, and doing it. An act changes the view alone. What the program must do for
//! it, such as reading a log, goes back as an effect.

mod advice;
mod catalogue;
mod deeper;
mod export;
mod file;
mod level;
mod mark;
mod mouse;
mod moves;
mod projects;
mod repair;
mod setting;
mod shape;
mod study;
mod updates;

use super::mode::{Mode, SettingPage, Step};
use super::trail::{Choice, Pick};
use super::{App, Ask, Effect, Need, Notice, Work};
use crate::copy;
use crate::model::look::{Days, Tab, turned};
use crate::model::study::View;
use crate::pages::quality::Tab as CodeTab;
use crate::pages::{Copied, Page};
use crate::shell::bars::filter;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Act {
    Quit,
    Stop,
    Page(Page),
    Turn(i8),
    /// From the menu into the page.
    Into,
    Move(By),
    /// The selected row's detail, so many lines further.
    Read(i8),
    Enter,
    Back,
    Explain,
    Refresh,
    /// Into the newer fastgate in this program's place.
    Restart,
    Find,
    Type(Edit),
    Keep,
    Sort(i8),
    /// From a project to the page's list of projects.
    Up,
    /// Analytics: one project of an export, or all of them.
    Project,
    Range,
    /// Show or hide the runs given `--filter` or `--case`.
    Narrowed,
    /// Show or hide the projects in temporary folders.
    Temporary,
    /// Choose the selected project for a removal, or leave it out again.
    Choose,
    ChooseTemporary,
    /// Show what removing the chosen projects takes, in a box that asks.
    RemoveProjects,
    /// Move the selected suggestion's status on.
    Mark,
    /// Take the recommended option of the selected row.
    Advice,
    /// List every recommended option that is not taken, to take them all.
    AllAdvice,
    /// Turn on what the selected row says is off, with its command.
    TurnOn,
    /// Read the lists of known vulnerabilities again.
    ReadLists,
    Copy,
    /// Copies the ID of the run in view.
    CopyId,
    /// The run the selected row came from, on the Runs page.
    OpenRun,
    Target(i8),
    /// A setting's pop-up: the option beside the picked one in a shared row; `←` elsewhere closes.
    Side(i8),
    /// A text field of a setting's pop-up: the cursor a character either way, or to an end.
    Cursor(i8),
    /// A setting's pop-up: save the value it shows.
    Save,
    /// A setting's list: `1` adds an item, `-1` deletes the selected one.
    Item(i8),
    Failure(i8),
    Match(i8),
    /// The other picture of a run: its time line, or its graph.
    Shape,
    /// Each node of the graph alone, or the many of them folded.
    Folds,
    /// Activity: the next tab, what its graphs count, what colours their bars.
    Tab(i8),
    Measure,
    Colour,
    /// Analytics: whose runs it reads, and what Compare holds them against.
    Source,
    Against,
    /// What Improve leaves out of its list.
    LeftOut,
    /// Improve: the whole list, the warnings alone, or what is ignored.
    Shows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum By {
    Rows(i8),
    Screens(i8),
    First,
    Last,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Edit {
    Add(char),
    Back,
    Word,
    All,
}

impl Edit {
    /// The longest text a field takes.
    pub(crate) const MOST: usize = 200;

    fn apply(self, text: &mut String) {
        match self {
            Self::Add(c) if text.chars().count() < Self::MOST && !c.is_control() => text.push(c),
            Self::Add(_) => {}
            Self::Back => {
                text.pop();
            }
            Self::Word => {
                let kept = text.trim_end().rfind(' ').map_or(0, |at| at + 1);
                text.truncate(kept);
            }
            Self::All => text.clear(),
        }
    }
}

impl App {
    pub(super) fn act(&mut self, act: Act) -> Vec<Effect> {
        match act {
            Act::Quit => return vec![Effect::Quit],
            Act::Stop => return vec![Effect::Stop],
            Act::Page(page) => self.go(page),
            Act::Turn(by) => self.go(self.page.turned(by)),
            Act::Into => self.step(Step::Into),
            Act::Move(by) => match self.shift_picture(by) {
                Some(effects) => return effects,
                None => self.shift(by),
            },
            Act::Read(by) => self.read_detail(by),
            Act::Enter => return self.deeper(),
            Act::Back => self.back(),
            Act::Explain => self.step(Step::Explain),
            Act::Refresh => {
                self.say("Reading everything again.");
                let mut effects = vec![Effect::Ask(Ask::Refresh)];
                effects.extend(self.read_projects());
                self.analyses.refresh();
                return effects;
            }
            Act::Restart => return self.restart(),
            Act::Find => {
                self.show_log();
                self.step(Step::StartFind);
            }
            Act::Type(edit) => self.typed(edit),
            Act::Keep => return self.keep(),
            Act::Sort(by) => self.sort(by),
            Act::Up => {
                self.trail.clear();
                if self.has_projects_above() {
                    self.up();
                }
            }
            Act::Project => self.pick(),
            Act::Range => self.range(),
            Act::Narrowed => self.narrowed(),
            Act::Temporary => self.temporary(),
            Act::Choose => self.choose_selected(),
            Act::ChooseTemporary => self.choose_temporary(),
            Act::RemoveProjects => return self.preview_removal(),
            Act::Mark => return self.mark(),
            Act::Advice => return self.take_advice(),
            Act::AllAdvice => self.preview_advice(),
            Act::TurnOn => return self.turn_on(),
            Act::ReadLists => return self.read_lists(),
            Act::Copy => return self.copy(),
            Act::CopyId => return self.copy_id(),
            Act::OpenRun => {
                self.open_linked_run();
                return Vec::new();
            }
            Act::Target(by) => return self.turn_target(by),
            Act::Side(by) => self.side(by),
            Act::Cursor(by) => self.editor(|e| e.cursor(by)),
            Act::Save => return self.save_shown(),
            Act::Item(by) => self.editor(|e| e.item(by)),
            Act::Failure(by) => {
                self.show_log();
                let shown = self.mode.opened_mut().map(|o| o.show_failure(by));
                if let Some(Err(why)) = shown {
                    self.say(why);
                }
            }
            Act::Match(by) => {
                self.show_log();
                self.show_match(by);
            }
            Act::Shape => self.turn_shape(),
            Act::Folds => self.turn_folds(),
            Act::Tab(by) => self.turn_tab(by),
            Act::Source => self.pick_source(),
            Act::Against => self.pick_against(),
            Act::LeftOut => self.left_out(),
            Act::Shows => self.turn_shows(),
            Act::Measure => self.look(|look| look.measure = look.measure.next()),
            Act::Colour => self.look(|look| look.colour = look.colour.next()),
        }
        Vec::new()
    }

    /// The key reader offers a step only where the mode knows it, so a refusal has nothing to
    /// say to a person.
    pub(super) fn step(&mut self, step: Step) {
        let _ = self.mode.advance(step);
    }

    fn typed(&mut self, edit: Edit) {
        match &mut self.mode {
            Mode::Finding => {
                edit.apply(&mut self.state_mut().find);
                self.need = Need::Person;
            }
            Mode::FindingInLog(opened) => {
                edit.apply(&mut opened.find);
                opened.find_from_top();
            }
            Mode::Reasoning(reason) => edit.apply(&mut reason.text),
            Mode::Picking(picker) => {
                edit.apply(&mut picker.typed);
                picker.at = 0;
            }
            Mode::Setting(SettingPage::Editor(editor)) => editor.typed(edit),
            _ => {}
        }
    }

    fn keep(&mut self) -> Vec<Effect> {
        let picker = match &self.mode {
            Mode::Setting(_) => return self.save_pick(),
            Mode::Reasoning(_) => return self.ignore(),
            Mode::Picking(picker) => picker,
            _ => {
                self.step(Step::EndFind);
                return Vec::new();
            }
        };
        let Some(pick) = picker.picked() else {
            self.say(&format!("{} Esc keeps what was on.", picker.of.none()));
            return Vec::new();
        };
        match pick {
            Pick::Source(export) => self.read_from(export),
            Pick::Versions(versions) => self.compare_with(versions),
            Pick::One(project) => self.scope.study.of_export(Some(project)),
            Pick::All => self.scope.study.of_export(None),
        }
        self.need = Need::Person;
        self.step(Step::Close);
        Vec::new()
    }

    fn pick(&mut self) {
        match self.exported() {
            Some(picker) => self.step(Step::Pick(picker)),
            None => self.say("Only an export on Analytics has a list of projects here."),
        }
    }

    fn sort(&mut self, by: i8) {
        let count = self.shown.as_ref().map_or(0, |s| s.fixed.sorts.len());
        if count == 0 {
            self.say("This page has one order.");
            return;
        }
        let state = self.state_mut();
        let steps = count + 1;
        state.sort = match by {
            ..0 => (state.sort + steps - 1) % steps,
            _ => (state.sort + 1) % steps,
        };
        // To see the top is why a person sorts.
        (state.choice, state.top) = (Choice::Lead, 0);
        self.need = Need::Person;
    }

    /// A change of how Activity is looked at. The keys mean nothing on the other pages.
    fn look(&mut self, change: impl FnOnce(&mut crate::model::look::Look)) {
        if self.page != Page::Activity || !self.scope.opened() {
            self.say("Only Activity has graphs to switch, once a project or all of them are open.");
            return;
        }
        change(&mut self.scope.look);
        self.lead();
    }

    fn turn_tab(&mut self, by: i8) {
        if self.page == Page::Improve {
            return self.turn_way(by);
        }
        if self.page.has_tabs() && !self.scope.opened() {
            return self.say(match self.page {
                Page::CodeQuality => "Press Enter on a project to see its tabs.",
                _ => "The tabs are in a project, or in all of them. Enter opens a row.",
            });
        }
        let (look, study) = (&mut self.scope.look, &mut self.scope.study);
        match self.page {
            Page::Activity => look.tab = turned(&Tab::ALL, look.tab, by),
            Page::Analytics => study.view = turned(&View::ALL, study.view, by),
            Page::CodeQuality => {
                self.scope.code_tab = turned(&CodeTab::ALL, self.scope.code_tab, by);
            }
            Page::Now | Page::Recent | Page::Runs => return self.turn_shape(),
            _ => {
                return self
                    .say("Activity, Analytics and Code quality have tabs. Improve has ways.");
            }
        }
        self.lead();
    }

    /// The next way to change what the selected row of Improve names.
    fn turn_way(&mut self, by: i8) {
        let shown = self.selected().zip(self.shown.as_ref());
        let row = shown.and_then(|(at, shown)| {
            let key = &shown.fixed.items.get(at)?.key.0;
            Some((key.clone(), shown.model.ways(at)))
        });
        let row = row.filter(|(_, ways)| ways.keys.len() > 1);
        let next = row.and_then(|(key, ways)| Some((key, ways.turned(by)?.clone())));
        if next.is_none() {
            return self.say("This row has no other way to choose.");
        }
        self.scope.worth.way = next;
        self.need = Need::Person;
    }

    /// Shows or hides what Improve leaves out at first.
    pub(super) fn left_out(&mut self) {
        if self.page != Page::Improve {
            self.say("Only Improve leaves something out of its list.");
            return;
        }
        if !self.scope.opened() {
            self.say("Open a project first. l shows there what its list leaves out.");
            return;
        }
        self.scope.worth.all = !self.scope.worth.all;
        self.say(match self.scope.worth.all {
            true => "What the last gates did not find any more, or what has no measured gain, is shown too. l hides it.",
            false => "Only what can win something now is shown. l shows the rest.",
        });
        self.need = Need::Person;
    }

    /// Another list starts at its own first row.
    fn lead(&mut self) {
        let state = self.state_mut();
        (state.choice, state.top) = (Choice::Lead, 0);
        self.need = Need::Person;
    }

    /// The next of the days the page can count, round to the first.
    fn range(&mut self) {
        let days = filter::days_of(self);
        let Some(at) = days.iter().position(|d| *d == filter::days_now(self)) else {
            let why = match self.page {
                Page::Now => "Now shows this moment.",
                Page::Recent => "Recent shows the newest runs, whenever they were.",
                Page::Vulnerabilities => {
                    "Vulnerabilities shows what the lists say now, so it has no time range."
                }
                Page::CodeQuality => "Choose a project with Enter before changing the days.",
                page if page.has_projects() && !self.scope.opened() => {
                    "The list of projects always counts 7 days. A project has its own days."
                }
                Page::Analytics => {
                    "Two versions are compared over every kept run. w compares days again."
                }
                Page::Improve => {
                    "Improve always looks at 7 days, because one day holds too few runs."
                }
                page if page.is_setup() => "Settings have no time range.",
                _ => "This page is coming soon and has no time range.",
            };
            self.say(why);
            return;
        };
        self.set_days(days[(at + 1) % days.len()]);
    }

    /// Counts full runs alone, or all runs, on every page that counts runs.
    fn narrowed(&mut self) {
        if !filter::counts_runs(self.page) {
            self.say(match self.page {
                Page::Analytics | Page::Improve => {
                    "This page counts every run, as its command does."
                }
                Page::Now | Page::Recent => "This page shows every run, narrowed ones too.",
                _ => "This page has no runs to hide.",
            });
            return;
        }
        self.scope.narrowed = !self.scope.narrowed;
        self.leave_out();
        self.say(match self.scope.narrowed {
            true => "All runs count, also those given --filter or --case. n leaves them out again.",
            false => "Only full runs count: those given --filter or --case are left out. n takes them in.",
        });
        self.need = Need::Person;
    }

    /// Shows or hides the projects in temporary folders, on every page.
    fn temporary(&mut self) {
        let Some(known) = self.cx().map(|cx| cx.temporary()).filter(|n| *n > 0) else {
            self.say("fastgate knows no project in a temporary folder.");
            return;
        };
        if !filter::lists_projects(self) {
            self.say(match self.scope.opened() {
                true => {
                    "This page is in one project. P shows temporary ones in the list of projects."
                }
                false => "This page lists no projects. P works where one does, such as on Runs.",
            });
            return;
        }
        self.scope.temporary = !self.scope.temporary;
        self.leave_out();
        let them = crate::fmt::count(known as u64, "temporary project", "temporary projects");
        self.say(&match self.scope.temporary {
            true => format!("Listed and counted now: {them}. P hides them."),
            false => {
                format!("Every page leaves out {them}. P shows them, and Global can remove them.")
            }
        });
        self.need = Need::Person;
    }

    /// The page keeps the old lists until the new ones are here.
    fn read_lists(&mut self) -> Vec<Effect> {
        if self.page != Page::Vulnerabilities {
            self.say("Only Vulnerabilities has lists to read again.");
            return Vec::new();
        }
        self.say("Reading the lists again. The page follows when they are here.");
        vec![Effect::Work(Work::ReadLists)]
    }

    /// The run pages share a range. Git history has its own.
    pub(super) fn set_days(&mut self, days: Days) {
        self.need = Need::Person;
        if self.page == Page::CodeQuality {
            self.scope.code_days = days;
            return;
        }
        self.scope.look.days = days;
        if let Some(range) = days.range() {
            self.scope.range = range;
        }
    }

    fn copy(&mut self) -> Vec<Effect> {
        let Some(cx) = self.cx() else {
            return Vec::new();
        };
        let file = self.file_path();
        let copied = match (file, self.mode.opened(), self.selected(), &self.shown) {
            (Some(path), ..) => Copied::whole(path),
            (None, Some(opened), ..) => opened.rerun(),
            (None, None, Some(at), Some(shown)) => shown.model.copy(&cx, at),
            (None, None, None, Some(shown)) => match shown.model.page_command() {
                Some(text) => Copied::whole(text.to_owned()),
                None => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        self.send(copied)
    }

    fn copy_id(&mut self) -> Vec<Effect> {
        let id = match (self.mode.opened(), self.cx(), self.selected(), &self.shown) {
            (Some(opened), ..) => opened.run_id().map(str::to_owned),
            (None, Some(cx), Some(at), Some(shown)) => shown.model.run_id(&cx, at),
            _ => None,
        };
        let none = || Copied::Nothing("Only a run that ended has an ID to copy.".into());
        self.send(id.map_or_else(none, Copied::whole))
    }

    /// Puts it on the clipboard and shows it, or says why there is nothing to copy.
    fn send(&mut self, copied: Copied) -> Vec<Effect> {
        let Some(cx) = self.cx() else {
            return Vec::new();
        };
        match copy::ready(copied, &cx.doc.folder) {
            Err(why) => {
                self.say(&why);
                Vec::new()
            }
            Ok((text, note)) => {
                self.notice = Some(Notice::Sent {
                    text: text.clone(),
                    note,
                });
                match self.takes {
                    copy::Takes::Never => Vec::new(),
                    _ => vec![Effect::Copy(text)],
                }
            }
        }
    }
}
