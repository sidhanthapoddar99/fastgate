//! The invocation's resource ceilings, applied within the machine and checkout limits.

use clap::{Arg, ArgMatches, builder::ValueParser};
use fastgate_queue::Cap;
use fastgate_workspace::config::amount::{Amount, Unit, parse};

pub(super) fn args() -> [Arg; 2] {
    [
        Arg::new("max-threads")
            .long("max-threads")
            .value_name("COUNT")
            .value_parser(clap::value_parser!(u32).range(1..))
            .help("Use at most this many worker threads, within all queue and project limits"),
        Arg::new("max-memory")
            .long("max-memory")
            .value_name("SIZE")
            .value_parser(ValueParser::new(memory))
            .help("Use at most this much memory, for example 8GiB, within all queue and project limits"),
    ]
}

fn memory(text: &str) -> Result<u64, String> {
    match parse(text, Unit::Memory)? {
        Amount::Count(bytes) if bytes > 0 => Ok(bytes),
        _ => Err("write a size above zero, such as 8GiB or 512MiB".into()),
    }
}

pub(super) fn read(args: &ArgMatches) -> Cap {
    Cap {
        threads: args.get_one::<u32>("max-threads").copied(),
        memory: args.get_one::<u64>("max-memory").copied(),
        ..Cap::default()
    }
}

pub(super) fn bind(plan: &str, mode: &super::plan::Mode<'_>, cap: Cap) -> String {
    format!(
        "{}; {plan}; limits {:?}/{:?}",
        mode.name(),
        cap.threads,
        cap.memory
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gate_limit_flags_require_positive_absolute_amounts() {
        let args = super::super::command()
            .try_get_matches_from(["gate", "--max-threads", "16", "--max-memory", "64GiB"])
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
                super::super::command()
                    .try_get_matches_from(["gate", flag, value])
                    .is_err()
            );
        }
    }
}
