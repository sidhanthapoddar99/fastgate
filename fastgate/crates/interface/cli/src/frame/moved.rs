//! The commands that went into `fastgate run`. Each ends as a usage error that gives the same call
//! in its new form, so a script that still has the old one never stays green without a check.

use super::path::{self, takes_separate_value};
use super::usage_error::quote;
use clap::Command;
use fastgate_diag::{Diagnostic, codes::cli::MOVED_COMMAND};
use std::iter::Skip;
use std::path::Path;
use std::slice::Iter;

/// Each old command, and the kind of check that it ran when it was one.
const MOVED: [(&str, Option<&str>); 3] = [
    ("gate", None),
    ("lint", Some("lint")),
    ("typecheck", Some("types")),
];

/// The name of the old command in `args`, and the error that says what to type now.
pub(super) fn told(root: &Command, args: &[String]) -> Option<(&'static str, Diagnostic)> {
    let at = path::command_at(root, args)?;
    let (name, kind) = MOVED.into_iter().find(|(name, _)| *name == args[at])?;
    let now = kind.map_or_else(String::new, |kind| format!(" --only {kind}"));
    let mut words = vec!["fastgate".to_owned()];
    words.extend(args[1..at].iter().cloned());
    words.push("run".to_owned());
    words.extend(Call::read(root, kind, args.iter().skip(at + 1)).words());
    let words: Vec<_> = words.iter().map(|word| quote(word)).collect();
    let told = Diagnostic::error(
        &MOVED_COMMAND,
        format!("`fastgate {name}` is now `fastgate run{now}`"),
    )
    .note("nothing was checked")
    .next(words.join(" "));
    Some((name, told))
}

/// What a call of an old command asked for.
#[derive(Default)]
struct Call {
    names: Vec<String>,
    only: Option<&'static str>,
    since: Option<String>,
    /// What `run` takes as it stands.
    others: Vec<String>,
}

impl Call {
    fn read(root: &Command, kind: Option<&'static str>, mut words: Skip<Iter<'_, String>>) -> Self {
        let run = root.find_subcommand("run").unwrap_or(root);
        let (mut call, mut whole) = (Self::default(), false);
        while let Some(word) = words.next() {
            let (flag, given) = match word.split_once('=') {
                Some((flag, given)) if flag.starts_with("--") => (flag, Some(given.to_owned())),
                _ => (word.as_str(), None),
            };
            let mut value = || given.clone().or_else(|| words.next().cloned());
            match flag {
                "--changed" if kind.is_none() => call.since = Some("HEAD".to_owned()),
                "--changed" | "--delta" => call.since = value(),
                "--all" => whole = true,
                "--test-all" => call.only = Some("tests"),
                "--test-target" => call.names.extend(value()),
                "--git" => call
                    .others
                    .extend(value().map(|name| folder(&name)).into_iter().flatten()),
                "--" | "-h" | "--help" => {}
                _ if !flag.starts_with('-') => call.names.push(word.clone()),
                _ => {
                    call.others.push(word.clone());
                    if takes_separate_value(run, word) || takes_separate_value(root, word) {
                        call.others.extend(value());
                    }
                }
            }
        }
        // The old commands took the uncommitted changes, unless somebody asked for something else.
        let chosen = whole || !call.names.is_empty() || call.only.is_some();
        if call.since.is_none() && !chosen {
            call.since = Some("HEAD".to_owned());
        }
        if call.names.is_empty() {
            call.only = call.only.or(kind);
        }
        call
    }

    fn words(self) -> impl Iterator<Item = String> {
        let only = self.only.map(|kind| ["--only".to_owned(), kind.to_owned()]);
        let since = self.since.map(|since| ["--delta".to_owned(), since]);
        let flags = [only, since].into_iter().flatten().flatten();
        self.names.into_iter().chain(flags).chain(self.others)
    }
}

/// The worktree that `--git` took by its path, its branch or its name.
fn folder(name: &str) -> [String; 2] {
    let name = name.strip_prefix("worktree:").unwrap_or(name);
    let flag = match name.starts_with('.') || Path::new(name).is_absolute() {
        true => "--dir",
        false => "--worktree",
    };
    [flag.to_owned(), name.to_owned()]
}

#[cfg(test)]
mod tests {
    use super::told;

    fn now(line: &str) -> Option<String> {
        let args: Vec<_> = line.split(' ').map(str::to_owned).collect();
        let (_, said) = told(&super::super::tree::tree(), &args)?;
        said.next_command().map(str::to_owned)
    }

    #[test]
    fn each_old_call_has_its_new_form() {
        for (old, new) in [
            ("gate", "run --delta HEAD"),
            ("gate --changed", "run --delta HEAD"),
            ("gate --delta main", "run --delta main"),
            (
                "gate --delta=main --no-fail-fast",
                "run --delta main --no-fail-fast",
            ),
            ("gate --all", "run"),
            ("gate --all --exact 3f0c --json", "run --exact 3f0c --json"),
            ("gate --test-all --no-cache", "run --only tests --no-cache"),
            (
                "gate --test-target api.unit --test-target web.unit",
                "run api.unit web.unit",
            ),
            ("gate --git fix --all", "run --worktree fix"),
            ("gate --git ../slot-3", "run --delta HEAD --dir ../slot-3"),
            (
                "gate --all --max-memory 8GiB --set checks.fail-fast=false",
                "run --max-memory 8GiB --set checks.fail-fast=false",
            ),
            ("lint", "run --only lint --delta HEAD"),
            ("lint api.lint", "run api.lint"),
            ("lint --changed main", "run --only lint --delta main"),
            (
                "lint --changed main api.lint --config c.yaml --agent",
                "run api.lint --delta main --config c.yaml --agent",
            ),
            ("typecheck", "run --only types --delta HEAD"),
            (
                "typecheck web.typecheck --no-cache",
                "run web.typecheck --no-cache",
            ),
        ] {
            let old = format!("fastgate {old}");
            assert_eq!(now(&old), Some(format!("fastgate {new}")), "{old}");
        }
    }

    #[test]
    fn what_stands_before_the_command_stays_there() {
        let old = "fastgate --json --dir ../api gate --help";
        let new = "fastgate --json --dir ../api run --delta HEAD";
        assert_eq!(now(old).as_deref(), Some(new));
    }

    #[test]
    fn only_the_command_itself_counts() {
        for line in [
            "fastgate",
            "fastgate run lint",
            "fastgate explain gate",
            "fastgate --help",
        ] {
            assert_eq!(now(line), None, "{line}");
        }
    }
}
