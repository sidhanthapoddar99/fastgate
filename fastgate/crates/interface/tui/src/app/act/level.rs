//! The two levels of a page about projects: the list of them, and the rows of one.

use crate::app::{App, Need};
use crate::model::scope::Depth;
use crate::pages::RowKey;

impl App {
    /// The page starts at its projects, with the one a person was last in selected, else the one
    /// of the folder in view. Where there is only one project, it starts in that one.
    pub(in crate::app) fn start(&mut self) {
        self.need = Need::Person;
        self.scope.depth = Depth::Projects;
        if !self.page.has_projects() {
            return;
        }
        let here = self.held.as_ref().and_then(|held| held.facts.here.as_ref());
        let lead = self.last.as_ref().or(here).map(|id| RowKey::opens(id));
        self.pages[self.page.place()]
            .at_mut(&Depth::Projects)
            .lead(lead);
        self.unsettled = true;
        self.settle_depth();
    }

    /// Opens the only project there is, once a document can tell. Until then the page waits at its
    /// list, and a person who went on by themselves is left where they are.
    pub(in crate::app) fn settle_depth(&mut self) {
        let Some(held) = self.held.as_ref().filter(|_| self.unsettled) else {
            return;
        };
        let projects = held.facts.names.projects();
        if projects.is_empty() || held.doc.temporary.is_coming() {
            return;
        }
        self.unsettled = false;
        if !self.page.has_projects() || self.scope.opened() {
            return;
        }
        let hidden = &held.facts.aside;
        let mut shown = projects.iter().filter(|id| !hidden.hides(id));
        if let (Some(only), None) = (shown.next().cloned(), shown.next()) {
            self.open_project(Depth::One(only));
        } else if self.state().is_new() {
            let lead = self.last.as_ref().or(held.facts.here.as_ref());
            let lead = lead.map(|id| RowKey::opens(id));
            self.state_mut().lead(lead);
        }
    }

    /// Into the project, or into all of them as one, on this page.
    pub(super) fn open_project(&mut self, depth: Depth) {
        // The text that found it did its job: the way back is to every project.
        self.pages[self.page.place()]
            .at_mut(&Depth::Projects)
            .find
            .clear();
        // The projects of this machine have nothing in an export.
        self.scope.study.export = None;
        self.open_at(depth);
    }

    pub(super) fn open_at(&mut self, depth: Depth) {
        if let Depth::One(id) = &depth {
            self.last = Some(id.clone());
        }
        self.pages[self.page.place()].open(&depth);
        self.scope.depth = depth;
        self.need = Need::Person;
        if let Some(held) = &mut self.held {
            held.facts.other_project();
        }
    }

    /// Whether the page is in a project and its list has another one to go to. A page that knows
    /// one project alone has no list worth a step.
    pub(crate) fn has_projects_above(&self) -> bool {
        let known = |app: &Self| {
            let held = app.held.as_ref();
            held.is_none_or(|held| held.facts.names.projects().len() > 1)
        };
        self.scope.opened() && known(self)
    }

    /// Back to the page's projects, with the one that was open selected.
    pub(super) fn up(&mut self) {
        let was = RowKey::opens_at(&self.scope.depth);
        self.scope.depth = Depth::Projects;
        // The list is of this machine.
        self.scope.study.export = None;
        self.need = Need::Person;
        let state = self.state_mut();
        if let Some(key) = was {
            state.choice = crate::app::trail::Choice::Row { key, at: 0 };
        }
    }
}
