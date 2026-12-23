//! Turning on what a row says is off: its own command, run where the person is.

use crate::app::mode::{Mode, Step};
use crate::app::{App, Ask, Effect, Need, Notice};

impl App {
    /// The command that turns on what the selected row says is off.
    pub(crate) fn repair(&self) -> Option<String> {
        let (cx, shown, at) = (self.cx()?, self.shown.as_ref()?, self.selected()?);
        shown.model.repair(&cx, at)
    }

    /// Gives the terminal to that command. It shows what it changes and asks before.
    pub(super) fn turn_on(&mut self) -> Vec<Effect> {
        match self.repair() {
            Some(command) => vec![Effect::RunHere(command)],
            None => {
                self.say("No command turns this row on.");
                Vec::new()
            }
        }
    }

    /// A click on the button of a row.
    pub(super) fn turn_on_at(&mut self, row: usize) -> Vec<Effect> {
        self.step(Step::Into);
        self.select(row);
        self.turn_on()
    }

    /// The view is back. The row's state is read again, and its box closes, because the row may
    /// have gone to those that are on.
    pub(crate) fn ran_here(&mut self, command: &str, ended: Result<(), String>) -> Vec<Effect> {
        if matches!(self.mode, Mode::Setting(_)) {
            self.step(Step::Close);
        }
        self.notice = Some(match ended {
            Ok(()) => Notice::Said(format!("`{command}` ended. Reading its row again.")),
            Err(why) => Notice::Failed(format!("`{command}`: {why}.")),
        });
        self.need = Need::Document;
        vec![Effect::Ask(Ask::Refresh)]
    }
}
