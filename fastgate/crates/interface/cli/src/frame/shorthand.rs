//! Root shortcuts for the worktree gate and a run across every boundary.
//! Rewrite before parsing so a worker or session restart replays the same command.

use super::path;
use clap::Command;
use std::ffi::OsString;

pub(super) const HELP: &str = "Shorthands:\n  --git <NAME>  Same as fastgate gate --git <NAME>\n  --all         Same as fastgate run --all\n";

fn names_git(word: &str) -> bool {
    word.strip_prefix("--git")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
}

/// Expand only root flags. Stop at a command, `--`, help or version.
pub(super) fn expand(root: &Command, args: &[OsString]) -> Vec<OsString> {
    let words: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut args = args.to_vec();
    if let Some(index) = path::root_flag_at(root, &words, names_git) {
        args.insert(index, "gate".into());
    } else if let Some(index) = path::root_flag_at(root, &words, |word| word == "--all") {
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
    fn root_shorthands_choose_the_command() {
        for (line, want) in [
            ("fastgate --git slot-3", "fastgate gate --git slot-3"),
            (
                "fastgate --json --git=../slot-3 --all",
                "fastgate --json gate --git=../slot-3 --all",
            ),
            (
                "fastgate --config-dir d --git w --delta R",
                "fastgate --config-dir d gate --git w --delta R",
            ),
            ("fastgate --git", "fastgate gate --git"),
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
            "fastgate gate --all",
            "fastgate queue exec -- echo --all",
            "fastgate -- --git w",
            "fastgate --help --git w",
            "fastgate --config-dir --git w",
            "fastgate --gitx w",
            "fastgate --git-dir w",
            "fastgate gate --git w",
            "fastgate run --git w",
        ] {
            assert_eq!(expanded(line), line, "{line}");
        }
    }
}
