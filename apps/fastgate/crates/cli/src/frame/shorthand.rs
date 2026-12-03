//! Root flags that stand for a command: `fastgate --delta-git REF …` is
//! `fastgate gate --delta-git REF …`, and `fastgate --git NAME …` is `fastgate gate --git NAME …`.
//!
//! The command line is rewritten before it is parsed, never after. A lane worker and a session
//! restart run this process's own arguments again, so they rewrite them the same way and parse the
//! same command. Bare `fastgate` holds no shorthand flag and is left as it is.

use super::path;
use clap::Command;
use std::ffi::OsString;
use std::fmt::Write;

/// One root flag and the command whose flag it is.
struct Shorthand {
    flag: &'static str,
    value: &'static str,
    command: &'static str,
}

const ALL: &[Shorthand] = &[
    Shorthand {
        flag: "--delta-git",
        value: "REF",
        command: "gate",
    },
    Shorthand {
        flag: "--git",
        value: "NAME",
        command: "gate",
    },
];

impl Shorthand {
    /// `--flag` or `--flag=value`.
    fn names(&self, word: &str) -> bool {
        word.strip_prefix(self.flag)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('='))
    }
}

/// `args` with a shorthand's command put before its flag, when the flag stands where the root's
/// own flags do: after `fastgate` and any root flags, before a command, `--`, help or version.
pub(super) fn expand(root: &Command, args: &[OsString]) -> Vec<OsString> {
    let words: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let mut args = args.to_vec();
    let found = path::root_flag_at(root, &words, |word| ALL.iter().any(|s| s.names(word)));
    if let Some(index) = found
        && let Some(shorthand) = ALL.iter().find(|s| s.names(&words[index]))
    {
        args.insert(index, shorthand.command.into());
    }
    args
}

/// The root help's section for the shorthands, one line each.
pub(super) fn help() -> String {
    let forms: Vec<String> = ALL
        .iter()
        .map(|s| format!("{} <{}>", s.flag, s.value))
        .collect();
    let width = forms.iter().map(String::len).max().unwrap_or(0);
    let mut out = String::from("Shorthands:\n");
    for (shorthand, form) in ALL.iter().zip(&forms) {
        let _ = writeln!(
            out,
            "  {form:<width$}  Same as fastgate {} {form}",
            shorthand.command
        );
    }
    out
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
    fn a_root_shorthand_becomes_its_command() {
        for (line, want) in [
            ("fastgate --delta-git R", "fastgate gate --delta-git R"),
            (
                "fastgate --delta-git=R --json",
                "fastgate gate --delta-git=R --json",
            ),
            (
                "fastgate --json --delta-git R",
                "fastgate --json gate --delta-git R",
            ),
            (
                "fastgate --config-dir d --delta-git R --all",
                "fastgate --config-dir d gate --delta-git R --all",
            ),
            ("fastgate --delta-git", "fastgate gate --delta-git"),
            ("fastgate --git slot-3", "fastgate gate --git slot-3"),
            (
                "fastgate --json --git=../slot-3 --all",
                "fastgate --json gate --git=../slot-3 --all",
            ),
            (
                "fastgate --git w --delta-git R",
                "fastgate gate --git w --delta-git R",
            ),
            (
                "fastgate --delta-git R --git w",
                "fastgate gate --delta-git R --git w",
            ),
        ] {
            assert_eq!(expanded(line), want, "{line}");
        }
    }

    #[test]
    fn anything_else_is_left_as_it_is() {
        for line in [
            "fastgate",
            "fastgate --json",
            "fastgate gate --delta-git R",
            "fastgate run --delta-git R",
            "fastgate -- --delta-git R",
            "fastgate --help --delta-git R",
            "fastgate --config-dir --delta-git R",
            "fastgate --delta-gitx R",
            "fastgate --gitx w",
            "fastgate --git-dir w",
            "fastgate gate --git w",
            "fastgate run --git w",
        ] {
            assert_eq!(expanded(line), line, "{line}");
        }
    }

    #[test]
    fn the_help_names_each_shorthand_and_its_command() {
        assert_eq!(
            super::help(),
            "Shorthands:\n  --delta-git <REF>  Same as fastgate gate --delta-git <REF>\n  \
             --git <NAME>       Same as fastgate gate --git <NAME>\n"
        );
    }
}
