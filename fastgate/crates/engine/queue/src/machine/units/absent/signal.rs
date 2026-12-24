//! Asking and stopping a run's tree through the unit that its launcher made.

use crate::machine::handoff::Payload;
use crate::machine::procs::Signal;
use fastgate_exec::isolation::stop::StopStep;
use fastgate_exec::isolation::{Backend, Unit};
use fastgate_exec::process::stop_grace;
use std::path::Path;
use std::time::Duration;

/// The trees a launcher can signal. No slice exists here, so none can be listed or signalled;
/// a run's own tree is the unit the launcher made, which its backend stops.
pub(crate) enum Tree<'a> {
    Slice(&'a Path),
    Unit(&'a Unit),
}

/// The tree of a launcher that made its run's unit: the unit its payload runs in.
pub(crate) fn group_tree(payload: &Payload) -> Option<Tree<'_>> {
    payload.unit().map(Tree::Unit)
}

/// How many of the tree's processes are left besides the launcher and its exited payload. A
/// unit counts its members itself and never holds the launcher.
pub(crate) fn others(tree: Tree<'_>) -> Result<usize, String> {
    match tree {
        Tree::Slice(dir) => Err(format!("{}: {}", dir.display(), super::ABSENT)),
        Tree::Unit(unit) => crate::machine::handoff::members(unit),
    }
}

/// The launcher's polite stop of its run.
#[derive(Default)]
pub(crate) struct Polite {
    /// Whether the payload was asked alone, because it asks the rest itself.
    passed_on: bool,
    /// Whether every process was asked.
    all: bool,
    pub(crate) cut: bool,
}

impl Polite {
    /// Asks the payload alone when it is another fastgate, which asks what it started itself.
    /// Asks the whole `tree` else, and what such a payload left behind.
    pub(crate) fn ask(&mut self, tree: Option<Tree<'_>>, payload: &Payload) -> Result<(), String> {
        let alone = |payload| {
            crate::machine::handoff::signal_child(payload, Signal::TERM).map_err(|e| e.to_string())
        };
        if !self.passed_on && payload.passes_a_stop_on() {
            self.passed_on = true;
            return alone(payload);
        }
        self.all = true;
        match tree {
            Some(tree) => send(tree, Signal::TERM),
            None => alone(payload),
        }
    }

    /// Kills all at once.
    pub(crate) fn cut(&mut self, tree: Option<Tree<'_>>, payload: &Payload) -> Result<(), String> {
        self.cut = true;
        match tree {
            Some(tree) => send(tree, Signal::KILL),
            None => crate::machine::handoff::signal_child(payload, Signal::KILL)
                .map_err(|e| e.to_string()),
        }
    }

    /// Whether a process may be there that is still to be asked.
    pub(crate) fn due(&self, payload: &Payload) -> bool {
        self.passed_on && !self.all && payload.ended()
    }

    /// How long the run may take to end once it was asked, or once it was cut. Where nothing can
    /// ask it, that is only the time in which it can read the cancel for itself.
    pub(crate) fn grace(&self) -> Duration {
        if self.cut || !Backend::host().is_ok_and(|host| host.kind().polite_stop()) {
            return crate::launch::GRACE;
        }
        stop_grace(if self.passed_on { 2 } else { 0 })
    }
}

/// Sends one step of a stop to the whole tree.
pub(crate) fn send(tree: Tree<'_>, sig: Signal) -> Result<(), String> {
    let step = if sig == Signal::KILL {
        StopStep::Hard
    } else {
        StopStep::Polite
    };
    match tree {
        Tree::Slice(dir) => Err(format!("{}: {}", dir.display(), super::ABSENT)),
        Tree::Unit(unit) => unit.stop(step).map(|_| ()),
    }
}
