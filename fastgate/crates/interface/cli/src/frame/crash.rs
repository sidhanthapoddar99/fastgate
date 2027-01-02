//! `fastgate __crash [main|thread|late]`: a hidden command that crashes on purpose, so a test can
//! check the panic handling of the shipped binary in any build profile. It is an argument, not a
//! variable, so nothing inherited can set it off; it is hidden from help and the catalog. Here too is
//! what a gate prints that crashed.

use super::emit::{self, Printed};
use super::exits::PANIC_EXIT;
use super::panic;
use super::spec::{Ctx, Outcome};
use crate::fault;
use clap::{Arg, ArgMatches, Command};
use fastgate_diag::Diagnostic;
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

/// Panics in a test's command that the test names, so it can read the end of a run and of a gate that
/// crashed. The message has the folder, as the message of a real panic can.
pub(super) fn for_test(ctx: &Ctx<'_>) {
    let told = |name| std::env::var(name).ok();
    if ctx.run_worker.is_none()
        && told("FG_TEST_RUNTIME").is_some()
        && told("FG_TEST_PANIC_IN").is_some_and(|name| ctx.path == [name])
    {
        let folder = std::env::current_dir().unwrap_or_default();
        panic!("the test asked for this panic in {}", folder.display());
    }
}

/// What a command prints that crashed with `panics`. The stream of a run tells of the crash at its
/// end. A gate has no stream and leaves no report, so for an `is_gate` the line about it stands here.
pub(super) fn told(panics: &[Diagnostic], streams: bool, is_gate: bool) -> Printed {
    let json = panic::json();
    let command = match (streams, is_gate) {
        (true, _) => "run",
        (false, true) => "gate",
        (false, false) => "",
    };
    let mut printed = emit::failed(json, command, panics, PANIC_EXIT);
    if streams || !is_gate {
        return printed;
    }
    let mut doc = emit::diagnostics_envelope(command, panics, PANIC_EXIT);
    let end = fault::End {
        kept: false,
        read: true,
    };
    fault::add(&mut doc, None, end);
    if json {
        printed.stdout =
            serde_json::to_string_pretty(&doc).expect("a JSON value serializes") + "\n";
    } else if let Some(line) = fault::for_reader(&doc) {
        printed.stdout = line + "\n";
    }
    printed
}
