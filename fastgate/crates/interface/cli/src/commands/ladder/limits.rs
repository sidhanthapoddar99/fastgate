//! The invocation's resource ceilings, applied within what the machine has.

use crate::selection::asked::Asked;
use clap::{Arg, ArgMatches, builder::ValueParser};
use fastgate_base::amount::{Amount, Unit, parse};
use fastgate_schedule::Cap;

pub(in crate::commands) fn args() -> [Arg; 2] {
    [
        Arg::new("max-threads")
            .long("max-threads")
            .value_name("COUNT")
            .value_parser(clap::value_parser!(u32).range(1..))
            .help("Use at most this many worker threads, within what the queue gives"),
        Arg::new("max-memory")
            .long("max-memory")
            .value_name("SIZE")
            .value_parser(ValueParser::new(memory))
            .help("Use at most this much memory, for example 8GiB, within what the queue gives"),
    ]
}

fn memory(text: &str) -> Result<u64, String> {
    match parse(text, Unit::Memory)? {
        Amount::Count(bytes) if bytes > 0 => Ok(bytes),
        _ => Err("write a size above zero, such as 8GiB or 512MiB".into()),
    }
}

/// Whether the command line sets one.
pub(in crate::commands) fn given(args: &ArgMatches) -> bool {
    read(args) != Cap::default()
}

pub(super) fn read(args: &ArgMatches) -> Cap {
    Cap {
        threads: args.get_one::<u32>("max-threads").copied(),
        memory: args.get_one::<u64>("max-memory").copied(),
        ..Cap::default()
    }
}

/// What the worker must find again: the plan, what was asked for, and the limits.
pub(super) fn bind(plan: &str, asked: &Asked, cap: Cap) -> String {
    let asked = serde_json::to_string(asked).expect("the request is plain data");
    let (threads, memory) = (cap.threads, cap.memory);
    format!("{asked}; {plan}; limits {threads:?}/{memory:?}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_limit_flags_require_positive_absolute_amounts() {
        let command = || clap::Command::new("run").args(super::args());
        let args = command()
            .try_get_matches_from(["run", "--max-threads", "16", "--max-memory", "64GiB"])
            .unwrap();
        let cap = read(&args);
        assert_eq!(cap.threads, Some(16));
        assert_eq!(cap.memory, Some(64 << 30));
        for (flag, value) in [
            ("--max-threads", "0"),
            ("--max-threads", "2-4"),
            ("--max-memory", "0MiB"),
            ("--max-memory", "40%"),
        ] {
            assert!(
                command()
                    .try_get_matches_from(["run", flag, value])
                    .is_err()
            );
        }
    }
}
