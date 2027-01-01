//! The open page worked out: its rows in order and its sections.

use super::trail::Choice;
use super::{App, Ask, Effect, Need, Work, listing};
use crate::cx::Gap;
use crate::model::worth::Way;
use crate::pages::runs::window::{self as runs_window, NEAR};
use crate::pages::{Enter, Fixed, Item, Page, PageModel, Paged, RowKey, Section};
use fastgate_status::{RunsAnchor, RunsAsk, RunsWanted};

/// The open page, worked out once and drawn many times.
pub(crate) struct Shown {
    pub(crate) fixed: Fixed,
    pub(crate) model: Box<dyn PageModel>,
    /// The listed rows as places in the page's items.
    pub(crate) rows: Vec<usize>,
    pub(crate) sections: Vec<Section>,
}

impl Shown {
    pub(crate) fn item(&self, row: usize) -> Option<&Item> {
        self.fixed.items.get(*self.rows.get(row)?)
    }

    pub(crate) fn group_of(&self, row: usize) -> usize {
        self.item(row).map_or(0, |item| item.group)
    }

    /// The heading this listed row stands under inside its box.
    pub(crate) fn heading(&self, row: usize) -> Option<&'static str> {
        self.model.heading(*self.rows.get(row)?)
    }

    /// Where the rows stand in the longer list the store read them from.
    pub(crate) fn paged(&self) -> Option<Paged> {
        self.model.paged()
    }

    /// How many listed rows stand before those of the window the store read.
    pub(crate) fn before_window(&self) -> usize {
        let from = self.paged().map_or(0, |p| p.from);
        self.rows.iter().take_while(|at| **at < from).count()
    }

    /// The row that is selected until a person picks one. `sorted`: a person chose the order.
    fn lead(&self, sorted: bool) -> usize {
        let first = |is: &dyn Fn(usize) -> bool| self.rows.iter().position(|at| is(*at));
        let found = match self.model.lead_box() {
            Some(group) => first(&|at| self.fixed.items[at].group == group),
            None if sorted => None,
            None => first(&|at| at == self.model.lead()),
        };
        found.unwrap_or(0)
    }

    /// The listed row that a step from the row `at` to the row `to` ends at. `None`: the first of
    /// the longer list, which the window read does not hold.
    pub(in crate::app) fn step(&self, at: usize, to: usize) -> Option<usize> {
        let before = self.before_window();
        // While the window holds the top of the list, the rows before it go straight on into it.
        if self.paged().is_none_or(|p| p.offset == 0) {
            return Some(to);
        }
        match at < before {
            true => (to < before).then_some(to),
            false => Some(to.max(before)),
        }
    }

    /// The listed row that holds this way now.
    fn row_of(&self, way: &Way) -> Option<Choice> {
        let holds = |at: &usize| self.model.ways(*at).hold(way);
        let at = self.rows.iter().position(holds)?;
        let key = self.item(at)?.key.clone();
        Some(Choice::Row { key, at })
    }

    /// The identity of every listed row.
    pub(in crate::app) fn keys(&self) -> Vec<&RowKey> {
        self.rows
            .iter()
            .map(|at| &self.fixed.items[*at].key)
            .collect()
    }
}

impl App {
    /// Where the selected row stands among the listed ones. `None` with no row.
    pub(crate) fn position(&self) -> Option<usize> {
        let (shown, state) = (self.shown.as_ref()?, self.state());
        if shown.rows.is_empty() {
            return None;
        }
        Some(match &state.choice {
            Choice::Row { at, .. } => (*at).min(shown.rows.len() - 1),
            Choice::Lead => shown.lead(state.sort > 0),
        })
    }

    /// The selected row as a place in the page's items.
    pub(crate) fn selected(&self) -> Option<usize> {
        let row = self.position()?;
        self.shown.as_ref()?.rows.get(row).copied()
    }

    /// The way that a person chose last, while the row that they selected holds it.
    fn held_way(&self) -> Option<&Way> {
        let way = self.scope.worth.way.as_ref()?;
        let at = self.selected()?;
        let chose = matches!(self.state().choice, Choice::Row { .. });
        let holds = chose && self.shown.as_ref()?.model.ways(at).hold(way);
        holds.then_some(way)
    }

    /// The column the rows are sorted by, and whether the largest stands first.
    pub(crate) fn sorted(&self) -> Option<(&'static str, bool)> {
        let at = self.state().sort.checked_sub(1)?;
        let sort = self.shown.as_ref()?.fixed.sorts.get(at)?;
        Some((sort.head, sort.largest_first))
    }

    /// What Enter does on the page now.
    pub(crate) fn enter(&self) -> Enter {
        match (self.cx(), &self.shown) {
            (Some(cx), Some(shown)) => shown.model.enter(&cx, self.selected()),
            _ => Enter::Nothing,
        }
    }

    /// Works out again what the message changed, and asks for what the page now needs. `before`:
    /// the page that was open then.
    pub(super) fn follow(&mut self, before: Page, effects: &mut Vec<Effect>) {
        self.ask_setup(effects);
        self.ask_settings(before, effects);
        self.ask_updates(effects);
        self.ask_projects(before, effects);
        self.ask_analysis(effects);
        self.leave_out();
        if self.page == Page::Integrations && self.agents == crate::cx::Agents::NotAsked {
            self.agents = crate::cx::Agents::Reading;
            effects.push(Effect::Work(Work::ReadIntegrations));
        }
        // The list asked for is known before the page is made, so a window of another list is not
        // taken for it.
        let asked = self.runs_asked.clone();
        self.runs_asked = self.runs_window();
        self.remake_now();
        self.scroll();
        self.ask_details(effects);
        let hidden = self.held.as_ref().map(|held| held.facts.aside.hidden());
        let wanted = RunsWanted {
            without: hidden.into_iter().flatten().cloned().collect(),
            project: self.scope.project().map(str::to_owned),
            // The lists of projects say of each how its checkouts went last.
            checkouts: self.page.has_projects() && !self.scope.opened(),
        };
        if self.runs_wanted != wanted {
            self.runs_wanted.clone_from(&wanted);
            effects.push(Effect::Ask(Ask::Runs(wanted)));
        }
        self.runs_asked = self.runs_window();
        if self.runs_asked != asked {
            effects.push(Effect::Ask(Ask::RunsWindow(self.runs_asked.clone())));
        }
    }

    /// Asks for what one page alone shows while that page is open: the slowest cases of a project,
    /// and the sums of its days or of every project.
    fn ask_details(&mut self, effects: &mut Vec<Effect>) {
        let opened = self.scope.opened();
        let cases = self.page == Page::Speed && opened;
        if std::mem::replace(&mut self.cases_asked, cases) != cases {
            effects.push(Effect::Ask(Ask::Cases(cases)));
        }
        let activity = match self.page {
            Page::Activity => true,
            Page::Analytics => !opened,
            _ => false,
        };
        if std::mem::replace(&mut self.activity_asked, activity) != activity {
            effects.push(Effect::Ask(Ask::Activity(activity)));
        }
    }

    /// Asks for what the open page says of many runs, when there is no answer to that yet or runs
    /// came since.
    fn ask_analysis(&mut self, effects: &mut Vec<Effect>) {
        let Some(cx) = self.cx() else {
            return;
        };
        let runs = match cx.commands() {
            // The next document says how many runs are kept.
            Err(Gap::Reading) => return,
            read => read.map_or(0, |commands| commands.kept),
        };
        let Some(ask) = crate::pages::asks(self.page, &cx) else {
            return;
        };
        if self.analyses.asks(&ask, runs, self.clock.steady_ms) {
            effects.push(Effect::Analyse(ask));
        }
    }

    /// The window of runs the Runs page needs: about the top for the page's own first row, the
    /// bottom after End past the runs read, and about the selected run once it comes near an edge
    /// of them past which the list goes on. Else the window asked for stays. `None` on any other
    /// page, and at the list of projects.
    fn runs_window(&self) -> Option<RunsAsk> {
        if self.page != Page::Runs || !self.scope.opened() {
            return None;
        }
        let cx = self.cx()?;
        let state = self.state();
        let list = runs_window::ask(&cx, state.sort, &state.find);
        let asked = self.runs_asked.as_ref();
        let asked = asked.filter(|a| runs_window::same_list(a, &list));
        let anchor = match (asked, &state.choice) {
            _ if self.runs_end => RunsAnchor::Bottom,
            (None, _) | (_, Choice::Lead) => match self.awaited_run() {
                Some(id) => RunsAnchor::Run(id),
                None => RunsAnchor::Top,
            },
            (Some(asked), Choice::Row { .. }) => self
                .near_edge()
                .map_or_else(|| asked.anchor.clone(), RunsAnchor::Run),
        };
        Some(RunsAsk { anchor, ..list })
    }

    /// The selected run, when it stands near an edge of the runs read past which the list goes on.
    /// One that runs or waits is no part of that list.
    fn near_edge(&self) -> Option<String> {
        let shown = self.shown.as_ref()?;
        let (paged, row, before) = (shown.paged()?, self.position()?, shown.before_window());
        let (at, rows) = (row.checked_sub(before)?, shown.rows.len() - before);
        let up = at < NEAR && paged.offset > 0;
        let down = at + NEAR >= rows && paged.offset + rows < paged.total;
        let key = &shown.item(row)?.key.0;
        (up || down).then(|| key.strip_prefix("run:").map(str::to_owned))?
    }

    /// Lists the page again now, where a step must know at once which row it holds.
    pub(super) fn remake_now(&mut self) {
        let need = std::mem::replace(&mut self.need, Need::Nothing);
        if need != Need::Nothing {
            self.remake(need);
        }
    }

    fn remake(&mut self, need: Need) {
        let Some(cx) = self.cx() else {
            return;
        };
        let state = self.state();
        let (fixed, model) = crate::pages::model(self.page, &cx);
        let sort = state.sort.checked_sub(1);
        let sort = sort.and_then(|at| Some((at, fixed.sorts.get(at)?)));
        // The store found and ordered a window's rows.
        let rows = match model.paged() {
            Some(p) => {
                let mut rows = listing::listed(&fixed.items[..p.from], sort, &state.find);
                rows.extend(p.from..fixed.items.len());
                rows
            }
            None => listing::listed(&fixed.items, sort, &state.find),
        };
        let moved = self
            .shown
            .as_ref()
            .and_then(Shown::paged)
            .zip(model.paged());
        let shown = Shown {
            rows,
            sections: model.sections(&cx),
            fixed,
            model,
        };
        // A list that is not read yet has no row to choose, so the choice waits for its rows.
        let runs_unread = self.page == Page::Runs && self.scope.opened() && !cx.runs_listed_here();
        let analysis_unread = || {
            let ask = crate::pages::asks(self.page, &cx);
            ask.is_some_and(|ask| matches!(self.analyses.answer(&ask), Err(Gap::Reading)))
        };
        let unread = runs_unread || analysis_unread();
        let need = if self.unread { Need::Person } else { need };
        // A new status can put an entry into another row.
        let held = self.held_way().and_then(|way| shown.row_of(way));
        let mut choice = held.unwrap_or_else(|| state.choice.clone());
        let bottom = self.runs_end
            && self
                .runs_asked
                .as_ref()
                .is_some_and(|a| a.anchor == RunsAnchor::Bottom);
        let ended = bottom
            && shown
                .paged()
                .is_some_and(|p| p.offset + shown.rows.len() - shown.before_window() >= p.total);
        let other = !ended && !unread && choice.settle(&shown.keys(), need == Need::Document);
        let last = shown.rows.len().checked_sub(1);
        self.shown = Some(shown);
        self.unread = unread;
        self.state_mut().choice = choice;
        // A window that moved keeps the same runs on the screen.
        if let Some((before, now)) = moved {
            let top = self.state().top + before.offset;
            self.state_mut().top = top.saturating_sub(now.offset);
        }
        if let (true, Some(last)) = (ended, last) {
            self.runs_end = false;
            self.select(last);
        }
        if other {
            self.say("The selected row is gone. The one in its place is selected.");
        }
        if !unread && let Some(key) = self.linked.take() {
            let at = self.position().and_then(|at| self.shown.as_ref()?.item(at));
            if self.page == Page::Runs && at.is_none_or(|item| item.key != key) {
                self.state_mut().choice = Choice::Lead;
                self.say("Its run is older than the days shown; t shows more.");
            }
        }
    }
}
