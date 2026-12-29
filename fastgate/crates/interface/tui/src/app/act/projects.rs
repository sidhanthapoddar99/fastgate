//! Choosing projects on Global and removing them: one step chooses, the next shows what would go,
//! and only a yes there removes it. No single key removes anything.

use crate::app::mode::{Mode, RemovalBox, SettingPage, Step};
use crate::app::trail::Choice;
use crate::app::{App, Ask, Effect, Need, Notice};
use crate::model::scope::Depth;
use crate::pages::{Page, RowKey};
use crate::projects::{Answer, Errand, List, Removal, bytes, count, size};

/// A list younger than this is good enough when Global is opened again.
const FRESH_MS: u64 = 60_000;

impl App {
    /// Asks for the projects when Global opens, unless they were read just before.
    pub(crate) fn ask_projects(&mut self, before: Page, effects: &mut Vec<Effect>) {
        if self.page != Page::Global {
            return;
        }
        let age = self.clock.steady_ms.saturating_sub(self.projects.read_ms);
        let old = before != Page::Global && age > FRESH_MS;
        if self.projects.list == List::NotRead || old {
            effects.extend(self.read_projects());
        }
    }

    /// Reads the list again where Global shows it, unless one is on its way.
    pub(super) fn read_projects(&mut self) -> Option<Effect> {
        let wanted = self.page == Page::Global && !self.projects.reading;
        self.projects.reading |= wanted;
        wanted.then_some(Effect::Projects(Errand::Read))
    }

    /// `false`, and says so, where there is no project to choose.
    fn has_projects(&mut self) -> bool {
        let said = match &self.projects.list {
            _ if self.page != Page::Global => "Only the Global page has projects to choose.",
            List::NotRead => "The projects are being read.",
            List::Failed(_) => "The projects could not be read. r reads them again.",
            List::Read(_) => return true,
        };
        self.say(said);
        false
    }

    pub(super) fn choose_selected(&mut self) {
        if !self.has_projects() {
            return;
        }
        match self.position().and_then(|at| self.project_at(at)) {
            Some(id) => self.choose(&id),
            None => self.say("Select a project first. They are in the box Projects."),
        }
    }

    /// The project of the listed row at this place.
    fn project_at(&self, at: usize) -> Option<String> {
        let item = self.shown.as_ref()?.item(at)?;
        item.key.as_project().map(str::to_owned)
    }

    /// A click on the mark of a row chooses its project. `false` anywhere else.
    pub(super) fn choose_at(&mut self, row: usize) -> bool {
        let Some(id) = self.project_at(row) else {
            return false;
        };
        self.step(Step::Into);
        self.select(row);
        self.choose(&id);
        true
    }

    fn choose(&mut self, id: &str) {
        let one = self.projects.all().iter().find(|one| one.project == id);
        let Some(one) = one else {
            return;
        };
        if let Some(why) = &one.active {
            let why = format!("It cannot be chosen: {why}.");
            return self.say(&why);
        }
        if !self.projects.chosen.remove(id) {
            self.projects.chosen.insert(id.to_owned());
        }
    }

    /// Every temporary project that can go, or none of them when all are chosen already.
    pub(super) fn choose_temporary(&mut self) {
        if !self.has_projects() {
            return;
        }
        let ids = self.projects.temporary().map(|one| one.project.clone());
        let ids: Vec<String> = ids.collect();
        let them = crate::fmt::count(ids.len() as u64, "temporary project", "temporary projects");
        let all = ids.iter().all(|id| self.projects.chosen.contains(id));
        let said = match (ids.is_empty(), all) {
            (true, _) => "No temporary project can go now.".to_owned(),
            (_, true) => {
                self.projects.chosen.retain(|id| !ids.contains(id));
                format!("{them} left out again.")
            }
            (_, false) => {
                self.projects.chosen.extend(ids);
                format!("{them} chosen. X shows what would go, and asks.")
            }
        };
        self.say(&said);
        self.show_projects();
    }

    /// Far from the projects on the page, the row under them is selected, so a person sees what is
    /// chosen now.
    fn show_projects(&mut self) {
        let at = self.position();
        let Some(shown) = &self.shown else {
            return;
        };
        let near = |at: usize| shown.item(at).is_some_and(|item| item.key.is_of_projects());
        let end = RowKey::remove_projects();
        let end = shown.keys().iter().position(|key| **key == end);
        if let Some(end) = end.filter(|_| !at.is_some_and(near)) {
            self.select_seen(end);
        }
    }

    /// Opens the box that shows what would go. Nothing goes without a yes there.
    pub(super) fn preview_removal(&mut self) -> Vec<Effect> {
        if !self.has_projects() {
            return Vec::new();
        }
        if let Some(removing) = self.projects.removing {
            let them = count(removing);
            self.say(&format!(
                "{them} being removed now. It is said here when that is done."
            ));
            return Vec::new();
        }
        let asked: Vec<String> = self.projects.chosen.iter().cloned().collect();
        if asked.is_empty() {
            self.say(
                "No project is chosen. Space or a click on [ ] chooses one, a every temporary one.",
            );
            return Vec::new();
        }
        self.step(Step::Set(SettingPage::Removal(RemovalBox {
            asked: asked.clone(),
            ..RemovalBox::default()
        })));
        vec![Effect::Projects(Errand::Preview(asked))]
    }

    /// Does what is picked in the box: removes what it shows, or closes it.
    pub(super) fn answer_removal(&mut self) -> Vec<Effect> {
        let Mode::Setting(SettingPage::Removal(asks)) = &self.mode else {
            return Vec::new();
        };
        let shown = if asks.remove { asks.goes() } else { &[] };
        let shown = shown.to_vec();
        self.step(Step::Close);
        if shown.is_empty() {
            self.say("Nothing was removed.");
            return Vec::new();
        }
        self.projects.removing = Some(shown.len());
        self.say(&format!("Removing {}…", count(shown.len())));
        self.need = Need::Document;
        vec![Effect::Projects(Errand::Remove(shown))]
    }

    pub(crate) fn projects_came(&mut self, answer: Answer) -> Vec<Effect> {
        match answer {
            Answer::List { last, .. } if self.projects.outdated => {
                self.projects.reading &= !last;
                self.projects.outdated &= !last;
                self.read_projects().into_iter().collect()
            }
            Answer::List { read, last } => {
                self.projects.reading &= !last;
                self.projects.read_ms = self.clock.steady_ms;
                match (read, &self.projects.list) {
                    (Ok(all), _) => self.projects.take(all),
                    // The list that is shown stays, and the notice says that it is not the newest.
                    (Err(why), List::Read(_)) => {
                        let why = format!("The projects could not be read again: {why}");
                        self.notice = Some(Notice::Failed(why));
                    }
                    (Err(why), _) => self.projects.list = List::Failed(why),
                }
                self.need = Need::Document;
                Vec::new()
            }
            Answer::Preview { asked, read } => {
                if let Mode::Setting(SettingPage::Removal(asks)) = &mut self.mode
                    && asks.asked == asked
                {
                    asks.read = Some(read);
                }
                Vec::new()
            }
            Answer::Removed(read) => self.removed(read),
        }
    }

    fn removed(&mut self, read: Result<Removal, String>) -> Vec<Effect> {
        self.projects.removing = None;
        self.projects.outdated = self.projects.reading;
        self.need = Need::Document;
        match read {
            Err(why) => {
                self.notice = Some(Notice::Failed(format!("The removal failed: {why}")));
            }
            Ok(removal) => {
                self.leave_removed(&removal);
                self.projects.removed(&removal);
                self.notice = Some(self.went(&removal));
            }
        }
        let mut effects = vec![Effect::Ask(Ask::Refresh)];
        effects.extend(self.read_projects());
        effects
    }

    /// When the selected project went, the sum under the list is selected, so what is said of the
    /// removal is not covered by the word that a row is gone.
    fn leave_removed(&mut self, removal: &Removal) {
        let state = self.pages[Page::Global.place()].at_mut(&Depth::Projects);
        let Choice::Row { key, at } = &state.choice else {
            return;
        };
        let gone = key.as_project();
        if gone.is_some_and(|id| removal.went().any(|one| one.project == id)) {
            let (key, at) = (RowKey::projects_sum(), *at);
            state.choice = Choice::Row { key, at };
        }
    }

    /// What went, and what could not go with the first reason. Each row that stays has its own.
    fn went(&self, removal: &Removal) -> Notice {
        let went: Vec<_> = removal.went().collect();
        let runs: u64 = went.iter().map(|one| one.runs).sum();
        let mut said = match went.len() {
            0 => "Nothing was removed.".to_owned(),
            n => format!(
                "Removed {}: {}, {}.",
                count(n),
                crate::fmt::count(runs, "run", "runs"),
                size(bytes(went.iter().map(|one| one.bytes)))
            ),
        };
        let stays = removal.stay.iter().map(|stays| {
            let name = self.cx().map(|cx| cx.facts.names.project(&stays.project));
            format!("{}: {}", name.as_ref().unwrap_or(&stays.project), stays.why)
        });
        let not: Vec<String> = stays.chain(removal.faults.iter().cloned()).collect();
        let Some(first) = not.first() else {
            return Notice::Said(said);
        };
        said.push_str(&format!(" Not removed: {first}"));
        if not.len() > 1 {
            said.push_str(&format!(" (and {} more)", not.len() - 1));
        }
        Notice::Failed(said)
    }
}
