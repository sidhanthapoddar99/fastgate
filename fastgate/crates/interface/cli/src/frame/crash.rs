//! `fastgate __crash [main|thread|late]`: a hidden command that crashes on purpose, so a test can
//! check the panic handling of the shipped binary in any build profile. It is an argument, not a
//! variable, so nothing inherited can set it off; it is hidden from help and the catalog.

use super::spec::Outcome;
use clap::{Arg, ArgMatches, Command};
use std::sync::atomic::{AtomicBool, Ordering};

pub(super) const NAME: &str = "__crash";

/// Set by `__crash late`: the frame panics after the guard, while it prints.
static LATE: AtomicBool = AtomicBool::new(false);

pub(super) fn command() -> Command {
    Command::new(NAME)
        .hide(true)
        .about("Crash on purpose, to test the panic handling")
        .arg(
            Arg::new("where")
                .value_parser(["main", "thread", "late"])
                .default_value("main")
                .help("Where to panic: in the command, on another thread, or after the command"),
        )
}

pub(super) fn run(m: &ArgMatches) -> Outcome {
    match m.get_one::<String>("where").map(String::as_str) {
        Some("thread") => {
            let _ = std::thread::Builder::new()
                .name("crash".into())
                .spawn(|| panic!("`fastgate __crash thread` asked for this panic"))
                .map(|h| h.join());
            Outcome::new().text("the thread crashed")
        }
        Some("late") => {
            LATE.store(true, Ordering::SeqCst);
            Outcome::new().text("crashing after the command")
        }
        _ => panic!("`fastgate __crash` asked for this panic"),
    }
}

/// Panics when `__crash late` ran. The frame calls it outside the guard.
pub(super) fn late() {
    if LATE.load(Ordering::SeqCst) {
        panic!("`fastgate __crash late` asked for this panic");
    }
}
