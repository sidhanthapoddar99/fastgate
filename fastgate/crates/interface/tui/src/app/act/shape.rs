//! The two pictures of a run, its time line and its graph, and the folds of the graph.

use super::By;
use crate::app::opened::{Opened, What};
use crate::app::{App, Effect, Need};
use crate::model::shape::Shows;
use crate::pages::Page;
use crate::pages::said::Does;
use crate::shell::opened::{InView, Plan};
use fastgate_status::Part;

/// The lines of the graph that one screen turns, in a window so short that it hides the log.
const SCREEN: i8 = 6;

impl App {
    /// Draws every run with this picture. The chosen target and the chosen row stay chosen.
    pub(super) fn show_as(&mut self, shows: Shows) -> Vec<Effect> {
        self.scope.shape.shows = shows;
        if let Some(opened) = self.mode.opened_mut() {
            (opened.hovered, opened.table_top) = (None, None);
            opened.pictured = true;
        }
        self.need = Need::Person;
        Vec::new()
    }

    /// The other picture. On a page it can stand below what the details show now, so the view says
    /// what changed.
    pub(super) fn turn_shape(&mut self) {
        let shows = self.turns_to();
        self.show_as(shows);
        if self.mode.opened().is_none() {
            self.say(match shows {
                Shows::Graph => "The details of a run end with its graph. v shows its time line.",
                Shows::TimeLine => {
                    "The details of a run end with its time line. v shows its graph."
                }
            });
        }
    }

    /// The picture that `v` shows: the other one, or in an opened run without room for it beside
    /// the log, the one that is kept.
    pub(crate) fn turns_to(&self) -> Shows {
        let shows = self.scope.shape.shows;
        match self.mode.opened().map(|run| InView::of(run, self.size)) {
            Some(InView::Log) => shows,
            _ => shows.other(),
        }
    }

    /// Moves through the picture that stands in the place of the log: down the lines of the graph,
    /// or from target to target of the time line. `None` where the log is in view.
    pub(super) fn shift_picture(&mut self, by: By) -> Option<Vec<Effect>> {
        let opened = self.mode.opened()?;
        if InView::of(opened, self.size) != InView::Picture {
            return None;
        }
        let lines = match by {
            By::Rows(by) => by,
            By::Screens(by) => by.saturating_mul(SCREEN),
            By::First => i8::MIN,
            By::Last => i8::MAX,
        };
        if self.scope.shape.shows == Shows::TimeLine {
            return Some(self.turn_target(lines.signum()));
        }
        let top = Plan::of(&self.cx()?, opened, self.size)
            .drawn
            .and_then(|drawn| drawn.turned(0, lines));
        if let (Some(opened), Some(top)) = (self.mode.opened_mut(), top) {
            (opened.hovered, opened.table_top) = (None, Some(top));
        }
        Some(Vec::new())
    }

    /// The log comes back in the place of the picture, for a key that shows something in it.
    pub(super) fn show_log(&mut self) {
        if let Some(opened) = self.mode.opened_mut() {
            opened.pictured = false;
        }
    }

    /// The run in view: the opened one, or that of the selected row.
    pub(crate) fn run_in_view(&self) -> Option<String> {
        if let Some(opened) = self.mode.opened() {
            return match &opened.what {
                What::Run(run) => Some(run.id.clone()),
                What::Cause(_) => None,
            };
        }
        let of_runs = matches!(self.page, Page::Now | Page::Recent | Page::Runs);
        let item = self.shown.as_ref()?.item(self.position()?)?;
        let id = item.key.0.strip_prefix("run:").filter(|_| of_runs)?;
        (!self.waits(id)).then(|| id.to_owned())
    }

    /// Whether this run is still in line, so nothing of it has a time or a result.
    fn waits(&self, id: &str) -> bool {
        let queue = self.held.as_ref().map(|held| &held.doc.queue);
        matches!(queue, Some(Part::Read(queue)) if queue.waiting.iter().any(|w| w.run == id))
    }

    /// Shows each node of the graph of the run in view, or folds them again.
    pub(super) fn turn_folds(&mut self) {
        if self.scope.shape.shows != Shows::Graph {
            return self.say("Only the graph of a run folds its checks. v shows it.");
        }
        let Some(run) = self.run_in_view() else {
            return self.say("This row has no run with a graph.");
        };
        self.hold_picture();
        self.scope.shape.turn(&run);
        self.need = Need::Person;
    }

    /// Shows each node of one fold. `run`: `None` for the opened one.
    pub(super) fn unfold(&mut self, run: Option<String>, key: &str) -> Vec<Effect> {
        if let Some(run) = run.or_else(|| self.run_in_view()) {
            self.hold_picture();
            self.scope.shape.open(&run, key);
            self.need = Need::Person;
        }
        Vec::new()
    }

    /// Keeps the first line in view of the picture of an opened run while its folds change, so
    /// what a person looked at does not jump away.
    fn hold_picture(&mut self) {
        let top = self.cx().and_then(|cx| {
            let plan = Plan::of(&cx, self.mode.opened()?, self.size);
            plan.drawn?.top()
        });
        if let Some(opened) = self.mode.opened_mut() {
            opened.table_top = top;
        }
    }

    /// What a click on a place in the details of a run does.
    pub(super) fn do_in_details(&mut self, does: Does) -> Vec<Effect> {
        match does {
            Does::Shows(shows) => self.show_as(shows),
            Does::Unfolds { run, key } => self.unfold(Some(run), &key),
            Does::Opens { run, target } => {
                let Some(run) = self.run_of(&run) else {
                    self.say("This run is no longer in the list.");
                    return Vec::new();
                };
                self.step(crate::app::mode::Step::Into);
                self.open(Opened::new(What::Run(Box::new(run)), Some(&target)))
            }
        }
    }
}
