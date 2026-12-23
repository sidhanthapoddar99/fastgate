//! A command that the live view shows, run where the view's screen was. The command has a terminal
//! of its own in there and asks its own questions, so nothing that it does to its terminal stays
//! behind, and it cannot outlive the view.

use fastgate_base::terminal::inner;
use std::ffi::OsString;
use std::io::{self, Write};
use std::path::Path;
use std::process::Command;

/// The word that stands for this program in a command that fastgate shows.
const OWN: &str = "fastgate";

/// Runs `command` to its end and waits for Enter, so what it said can be read. A change to the
/// computer needs a yes: a command of fastgate asks for it itself, and any other is asked about
/// here. Why it did not do its part, if so. `stop` says that the view has to end.
pub(super) fn run(command: &str, stop: &dyn Fn() -> bool) -> Result<(), String> {
    run_by(leader, command, stop)
}

/// This program again, which gets a command's words, makes itself the leader of its terminal and
/// starts the command in its place.
fn leader(own: &Path) -> Command {
    let mut leader = Command::new(own);
    leader.args(["tui", "--lead"]);
    leader
}

/// What the leader does. It returns only when it could not, with why.
pub(super) fn lead<'a>(mut words: impl Iterator<Item = &'a OsString>) -> String {
    let Some(program) = words.next() else {
        return "there is no command to run".to_owned();
    };
    let error = inner::lead(Command::new(program).args(words));
    format!("{} could not start: {error}", program.display())
}

fn run_by(
    leader: fn(&Path) -> Command,
    command: &str,
    stop: &dyn Fn() -> bool,
) -> Result<(), String> {
    let mut words = command.split_whitespace();
    let program = words.next().ok_or("there is no command to run")?;
    // The view's own file, also after an install put another one in its place.
    let own = fastgate_base::own_program::startable()
        .map_err(|e| format!("fastgate's own program was not found: {e}"))?;
    say(&format!("$ {command}\n"));
    let mut start = leader(&own);
    if program == OWN {
        start.arg(&own);
    } else {
        let said = ask("Run this command? Type yes to proceed: ", stop);
        if said.is_none_or(|said| said.trim() != "yes") {
            return Err("nothing ran, without a yes".to_owned());
        }
        start.arg(program);
    }
    start.args(words);
    let ended = match inner::run(start, stop) {
        Ok(Some(status)) if status.success() => Ok(()),
        Ok(Some(status)) => Err(match status.code() {
            Some(code) => format!("the command ended with exit code {code}"),
            None => "the command was stopped".to_owned(),
        }),
        // The view ends too, so there is nobody to ask for Enter.
        Ok(None) => return Err("the command was stopped with the view".to_owned()),
        Err(error) => Err(format!("{program} could not start: {error}")),
    };
    if let Err(why) = &ended {
        say(&format!("\n{why}\n"));
    }
    ask("\nPress Enter to go back to the live view. ", stop);
    ended
}

/// The line that is typed now, shown as it is typed. `None`: a Ctrl-C, a Ctrl-D, an Esc or a
/// request to stop came first, or the terminal is gone.
fn ask(question: &str, stop: &dyn Fn() -> bool) -> Option<String> {
    inner::forget_typed();
    say(question);
    let mut line = String::new();
    loop {
        for byte in inner::typed(stop)? {
            match byte {
                b'\r' | b'\n' => {
                    say("\n");
                    return Some(line);
                }
                0x03 | 0x04 | 0x1b => {
                    say("\n");
                    return None;
                }
                0x08 | 0x7f if line.pop().is_some() => say("\u{8} \u{8}"),
                b' '..=b'~' => {
                    line.push(char::from(byte));
                    say(char::from(byte).encode_utf8(&mut [0; 4]));
                }
                _ => {}
            }
        }
    }
}

/// To the terminal, which is in raw mode and does not go to the start of a new line by itself.
/// One that is gone has nobody to read it.
fn say(text: &str) {
    let mut out = io::stderr().lock();
    let text = text.replace('\n', "\r\n");
    let _ = out.write_all(text.as_bytes()).and_then(|()| out.flush());
}

#[cfg(all(test, target_os = "linux"))]
mod tests;
