//! `fastgate __flood [KIB]`: a hidden command that prints more than a pipe buffer holds, so a test
//! can close the pipe after one line and check that fastgate ends quietly with its own exit code.

use super::spec::Outcome;
use clap::{Arg, ArgMatches, Command, value_parser};

pub(super) const NAME: &str = "__flood";

pub(super) fn command() -> Command {
    Command::new(NAME)
        .hide(true)
        .about("Print many lines, to test a reader that closes the pipe early")
        .arg(
            Arg::new("kib")
                .value_parser(value_parser!(u32).range(1..=65536))
                .default_value("1024")
                .help("About how many KiB to print"),
        )
}

pub(super) fn run(m: &ArgMatches) -> Outcome {
    let kib = m.get_one::<u32>("kib").copied().unwrap_or(1024);
    let line = format!("{}\n", "x".repeat(63));
    let lines: Vec<String> = (0..kib * 16).map(|i| format!("{i:08} {line}")).collect();
    // Both forms carry every line, so each is larger than a pipe buffer.
    Outcome::new()
        .text(lines.concat())
        .field("count", lines.len())
        .field("lines", &lines)
}
