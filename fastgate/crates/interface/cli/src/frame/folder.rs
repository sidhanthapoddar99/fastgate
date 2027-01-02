//! `--dir` and `--worktree`: act as if fastgate had been started in the folder they name.
//!
//! The first process finds the folder and restarts itself there without the two options, so every
//! step after it, the config's paths, the stored passes and the children's environment included,
//! is the same as after `cd`. The folder travels in a private pair of arguments, to the restart and
//! to every worker, and serves one purpose: a printed command names the folder, so it works where
//! the first process was started.

use super::spec::Failure;
use super::usage_error::quote;
use super::{leaf, shorthand};
use clap::{Arg, ArgMatches, Command, value_parser};
use fastgate_base::path::canonical;
use fastgate_diag::codes::cli as code;
use fastgate_diag::{Diagnostic, codes::run::CANNOT_START};
use fastgate_workspace::git::{Worktree, left_behind};
use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const HANDED: &str = "__in-dir";
const DIR: &str = "dir";
const WORKTREE: &str = "worktree";

/// The folder the first process moved to, when one of the options named it.
static NAMED: OnceLock<PathBuf> = OnceLock::new();

pub(super) fn args() -> [Arg; 2] {
    [
        Arg::new(DIR)
            .short('C')
            .long(DIR)
            .global(true)
            .value_name("DIR")
            .value_parser(value_parser!(PathBuf))
            .help("Act as if started in DIR")
            .long_help(
                "Act as if started in DIR: its project, its config and its stored passes. A \
                 relative path in another option, such as --config, counts from DIR.",
            ),
        Arg::new(WORKTREE)
            .long(WORKTREE)
            .global(true)
            .value_name("NAME")
            .value_parser(value_parser!(OsString))
            .help("Act as if started in this repository's worktree NAME, a branch or a folder name")
            .long_help(
                "Act as if started in the worktree NAME of this repository, or of the one in --dir. \
                 NAME is the branch it has checked out or its folder's name.",
            ),
    ]
}

/// Takes the private pair off `args`, whose first word is the program's name.
pub(super) fn take(args: &mut Vec<OsString>) {
    if args.get(1).is_some_and(|word| word == HANDED) && args.len() > 2 {
        let _ = NAMED.set(PathBuf::from(args.remove(2)));
        args.remove(1);
    }
}

/// The arguments without the private pair at their start.
pub(crate) fn typed(args: impl IntoIterator<Item = OsString>) -> impl Iterator<Item = OsString> {
    let mut args = args.into_iter().peekable();
    if args.next_if(|word| word == HANDED).is_some() {
        let _ = args.next();
    }
    args
}

/// The private pair, for a process that runs this command line again.
pub(super) fn handed() -> impl Iterator<Item = OsString> {
    let dir = NAMED.get().into_iter();
    dir.flat_map(|dir| [HANDED.into(), dir.clone().into_os_string()])
}

/// A printed command as it works from where fastgate was started: with the folder, when an option
/// named one. A command that reads no project stays as it is.
pub(crate) fn command(text: &str) -> Cow<'_, str> {
    match NAMED.get() {
        Some(dir) => within(dir, text),
        None => Cow::Borrowed(text),
    }
}

fn within<'a>(dir: &Path, text: &'a str) -> Cow<'a, str> {
    const ANYWHERE: [&str; 5] = ["--dir", "explain", "help", "--help", "--skill"];
    let (program, flag, rest) = if let Some(rest) = text.strip_prefix("fastgate ") {
        ("fastgate", "--dir", rest)
    } else if let Some(rest) = text.strip_prefix("git ") {
        ("git", "-C", rest)
    } else {
        return Cow::Borrowed(text);
    };
    let first = rest.split(' ').next().unwrap_or_default();
    if ANYWHERE.contains(&first) || first == flag || rest.ends_with(" --help") {
        return Cow::Borrowed(text);
    }
    let dir = quote(&dir.to_string_lossy());
    Cow::Owned(format!("{program} {flag} {dir} {rest}"))
}

/// Restarts fastgate in the folder that the options in `m` name. Returns when they name none, or
/// with why it could not.
pub(super) fn enter(root: &Command, args: &[OsString], m: &ArgMatches) -> Result<(), Failure> {
    let given = leaf(m);
    let dir = given.get_one::<PathBuf>(DIR);
    let worktree = given.get_one::<OsString>(WORKTREE);
    if dir.is_none() && worktree.is_none() {
        return Ok(());
    }
    let from = std::env::current_dir().map_err(|error| {
        let cause = format!("the current folder could not be read ({error})");
        Diagnostic::error(&CANNOT_START, cause)
    })?;
    let mut to = match dir {
        Some(dir) => existing(&from, dir)?,
        None => from.clone(),
    };
    if let Some(name) = worktree {
        to = Worktree::named(&to, &name.to_string_lossy()).map_err(|mut error| {
            if dir.is_some() {
                error.next = Some(within(&to, "git worktree list").into_owned());
            }
            error
        })?;
    }
    let mut typed = args.to_vec();
    if let Some(dir) = dir {
        typed = without(root, &typed, DIR, &["--dir", "-C"], dir.as_os_str())?;
    }
    if let Some(name) = worktree {
        typed = without(root, &typed, WORKTREE, &["--worktree"], name)?;
    }
    let stale = left_behind(&from, &to)?;
    let error = fastgate_base::launch::replace_current(|command| {
        command.current_dir(&to).arg(HANDED).arg(&to);
        command.args(typed.iter().skip(1));
        // A shell's `cd` keeps this one in step with the folder.
        if std::env::var_os("PWD").is_some() {
            command.env("PWD", &to);
        }
        for name in stale {
            command.env_remove(name);
        }
    });
    let cause = format!("could not start in {} ({error})", to.display());
    Err(Diagnostic::error(&CANNOT_START, cause).into())
}

/// The folder `dir` names from `from`, or a usage error that says how far the path goes.
fn existing(from: &Path, dir: &Path) -> Result<PathBuf, Failure> {
    let asked = from.join(dir);
    let refused = |why: &str| {
        let cause = format!("`--dir {}`: {why}", quote(&dir.to_string_lossy()));
        Diagnostic::error(&code::USAGE, cause)
    };
    match canonical(&asked) {
        Ok(folder) if folder.is_dir() => Ok(folder),
        Ok(file) => Err(refused(&format!("{} is not a folder", file.display())).into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let refused = refused(&format!("there is no folder {}", asked.display()));
            let above = asked.ancestors().skip(1).find_map(|a| canonical(a).ok());
            Err(match above {
                Some(above) => refused.note(format!("{} is there", above.display())),
                None => refused,
            }
            .into())
        }
        Err(error) => Err(refused(&format!("{} ({error})", asked.display())).into()),
    }
}

/// `args` without the option `id`, which the parser read as `value`. The parser also says which
/// words were the option, because the same words after a wrapper's command belong to that command.
fn without(
    root: &Command,
    args: &[OsString],
    id: &str,
    spellings: &[&str],
    value: &OsStr,
) -> Result<Vec<OsString>, Failure> {
    let joined = |start: &str| {
        let mut word = OsString::from(start);
        word.push(value);
        word
    };
    for at in 1..args.len() {
        let words = spellings.iter().find_map(|spelling| {
            let short = !spelling.starts_with("--");
            if args[at] == *spelling {
                (args.get(at + 1).map(OsString::as_os_str) == Some(value)).then_some(2)
            } else if args[at] == joined(&format!("{spelling}="))
                || (short && args[at] == joined(spelling))
            {
                Some(1)
            } else {
                None
            }
        });
        let Some(words) = words else { continue };
        let mut left = args.to_vec();
        left.drain(at..at + words);
        let parsed = root
            .clone()
            .try_get_matches_from(shorthand::expand(root, &left));
        if parsed.is_ok_and(|m| !leaf(&m).contains_id(id)) {
            return Ok(left);
        }
    }
    Err(Diagnostic::error(&code::USAGE, format!("`--{id}` is given more than once")).into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::tree::tree;

    fn cut(line: &str) -> String {
        let args: Vec<OsString> = line.split(' ').map(Into::into).collect();
        let root = tree();
        let m = root
            .clone()
            .try_get_matches_from(shorthand::expand(&root, &args))
            .expect("parses");
        let dir = leaf(&m).get_one::<PathBuf>(DIR).expect("a folder");
        match without(&root, &args, DIR, &["--dir", "-C"], dir.as_os_str()) {
            Ok(left) => left
                .iter()
                .map(|word| word.to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join(" "),
            Err(refused) => refused.0[0].cause.clone(),
        }
    }

    #[test]
    fn the_option_leaves_the_command_line_wherever_it_was() {
        for line in [
            "fastgate --dir a run t",
            "fastgate --dir=a run t",
            "fastgate -C a run t",
            "fastgate -Ca run t",
            "fastgate run -C=a t",
            "fastgate run t --dir a",
        ] {
            assert_eq!(cut(line), "fastgate run t", "{line}");
        }
        assert_eq!(
            cut("fastgate -C a run --worktree w"),
            "fastgate run --worktree w"
        );
    }

    #[test]
    fn the_words_of_a_wrapped_command_stay() {
        assert_eq!(
            cut("fastgate -C a queue exec -- make -C a"),
            "fastgate queue exec -- make -C a"
        );
    }

    #[test]
    fn an_option_given_twice_is_refused() {
        let refused = "`--dir` is given more than once";
        assert_eq!(cut("fastgate --dir a run --dir b"), refused);
    }

    #[test]
    fn a_printed_command_names_the_folder_once_and_only_where_it_matters() {
        let dir = Path::new("/a b");
        for (text, want) in [
            (
                "fastgate run t --case x",
                "fastgate --dir '/a b' run t --case x",
            ),
            ("fastgate --dir '/a b' run t", "fastgate --dir '/a b' run t"),
            ("fastgate explain FG1001", "fastgate explain FG1001"),
            ("fastgate queue --help", "fastgate queue --help"),
            ("git worktree list", "git -C '/a b' worktree list"),
            ("ls -l /x", "ls -l /x"),
        ] {
            assert_eq!(within(dir, text), want);
        }
    }

    #[test]
    fn the_private_pair_is_not_part_of_what_was_typed() {
        let words = |line: &str| line.split(' ').map(OsString::from).collect::<Vec<_>>();
        let rest: Vec<_> = typed(words("__in-dir /a run t")).collect();
        assert_eq!(rest, words("run t"));
        assert_eq!(typed(words("run t")).count(), 2);
    }
}
