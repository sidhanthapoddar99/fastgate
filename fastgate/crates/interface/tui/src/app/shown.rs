//! The open page worked out: its rows in order and its sections.

use super::trail::Choice;
use super::{App, Effect, Need, listing};
use crate::pages::{Enter, Fixed, Item, Page, PageModel, RowKey, Section};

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

    /// The identity of every listed row.
    pub(super) fn keys(&self) -> Vec<&RowKey> {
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
            Choice::Lead if state.sort > 0 => 0,
            Choice::Lead => {
                let lead = shown.model.lead();
                shown.rows.iter().position(|r| *r == lead).unwrap_or(0)
            }
        })
    }

    /// The selected row as a place in the page's items.
    pub(crate) fn selected(&self) -> Option<usize> {
        let row = self.position()?;
        self.shown.as_ref()?.rows.get(row).copied()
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
        if self.page == Page::Integrations && self.agents == crate::cx::Agents::NotAsked {
            self.agents = crate::cx::Agents::Reading;
            effects.push(Effect::ReadIntegrations);
        }
        let need = std::mem::replace(&mut self.need, Need::Nothing);
        if need != Need::Nothing {
            self.remake(need);
        }
        self.scroll();
        let cases = self.page == Page::Speed;
        if cases != (before == Page::Speed) {
            effects.push(Effect::ReadCases(cases));
        }
        let activity = self.page == Page::Analytics;
        if activity != (before == Page::Analytics) {
            effects.push(Effect::ReadActivity(activity));
        }
        if self.runs_of != self.scope.project {
            self.runs_of.clone_from(&self.scope.project);
            effects.push(Effect::ReadRunsOf(self.runs_of.clone()));
        }
        let row = self.position();
        let row = row.and_then(|row| self.shown.as_ref()?.item(row));
        if let Some(key) = row
            .and_then(|item| item.key.as_setting())
            .map(str::to_owned)
            && self.asked.insert(key.clone())
        {
            effects.push(Effect::About(key));
        }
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
        let shown = Shown {
            rows: listing::listed(&fixed.items, sort, &state.find),
            sections: model.sections(&cx),
            fixed,
            model,
        };
        let mut choice = state.choice.clone();
        let other = choice.settle(&shown.keys(), need == Need::Document);
        self.shown = Some(shown);
        self.state_mut().choice = choice;
        if other {
            self.say("The selected row is gone. The one in its place is selected.");
        }
    }
}
