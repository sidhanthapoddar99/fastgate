//! The root shortcut for a run of everything.
//! Rewrite before parsing so a worker or session restart replays the same command.

use super::path;
use clap::Command;
use std::ffi::OsString;

pub(super) const HELP: &str = "Shorthand:\n  --all  Same as fastgate run --all\n";

/// Expand only the root flag. Stop at a command, `--`, help or version.
pub(super) fn expand(root: &Command, args: &[OsString]) -> Vec<OsString> {
    let words: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut args = args.to_vec();
    if let Some(index) = path::root_flag_at(root, &words, |word| word == "--all") {
        args.insert(index, "run".into());
    }
    args
}

#[cfg(test)]
mod tests {
    use super::expand;

    fn expanded(line: &str) -> String {
        let args: Vec<_> = line.split(' ').map(Into::into).collect();
        let out = expand(&super::super::tree::tree(), &args);
        out.iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn the_root_shorthand_chooses_the_command() {
        for (line, want) in [
            (
                "fastgate --config-dir d --all --no-cache",
                "fastgate --config-dir d run --all --no-cache",
            ),
            ("fastgate --all", "fastgate run --all"),
            ("fastgate --json --all", "fastgate --json run --all"),
        ] {
            assert_eq!(expanded(line), want, "{line}");
        }
    }

    #[test]
    fn anything_else_is_left_as_it_is() {
        for line in [
            "fastgate",
            "fastgate --json",
            "fastgate --help --all",
            "fastgate run --all",
            "fastgate queue exec -- echo --all",
            "fastgate -- --all",
            "fastgate --config-dir --all",
            "fastgate --allx",
        ] {
            assert_eq!(expanded(line), line, "{line}");
        }
    }
}
