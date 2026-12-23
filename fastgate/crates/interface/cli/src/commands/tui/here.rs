//! A command that the live view shows, run in the view's own terminal while the view is off it.
//! The command asks its own questions there, so a password is between it and the person.

use crate::frame::confirm::{self, Answer};
use std::io::{self, Write};
use std::process::Command;

/// The word that stands for this program in a command that fastgate shows.
const OWN: &str = "fastgate";

/// Runs `command` to its end and waits for Enter, so what it said can be read. A change to the
/// computer needs a yes: a command of fastgate asks for it itself, and any other is asked about
/// here. Why it did not do its part, if so.
pub(super) fn run(command: &str) -> Result<(), String> {
    fastgate_base::terminal::lent(|| {
        let ended = start(command);
        if let Err(why) = &ended {
            say(&format!("{why}\n"));
        }
        say("\nPress Enter to go back to the live view. ");
        // The terminal's own line input, so a Ctrl-C or a closed terminal needs no care here.
        let _ = io::stdin().read_line(&mut String::new());
        ended
    })
}

fn start(command: &str) -> Result<(), String> {
    let mut words = command.split_whitespace();
    let program = words.next().ok_or("there is no command to run")?;
    let shown = format!("$ {command}");
    let mut start = if program == OWN {
        say(&format!("{shown}\n\n"));
        // The view's own file, also after an install put another one in its place.
        let own = fastgate_base::own_program::startable();
        Command::new(own.map_err(|e| format!("fastgate's own program was not found: {e}"))?)
    } else {
        let asked = confirm::ask(false, &shown, "Run this command?");
        match asked.map_err(|e| format!("the question could not be asked: {e}"))? {
            Answer::Yes => Command::new(program),
            Answer::No | Answer::NotAsked => return Err("nothing ran, without a yes".to_owned()),
        }
    };
    match fastgate_base::launch::status(start.args(words)) {
        Ok(status) if status.success() => Ok(()),
        Ok(status) => Err(match status.code() {
            Some(code) => format!("the command ended with exit code {code}"),
            None => "the command was stopped".to_owned(),
        }),
        Err(error) => Err(format!("{program} could not start: {error}")),
    }
}

/// To the terminal, where the command says its part too. One that is gone has nobody to read it.
fn say(text: &str) {
    let mut out = io::stderr().lock();
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
