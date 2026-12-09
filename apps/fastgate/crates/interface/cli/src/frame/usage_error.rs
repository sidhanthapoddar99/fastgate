//! A parser error as a diagnostic: a typo names the closest command or flag, and every usage error
//! exits 2 with the command's help as the next step.

use clap::error::{ContextKind, ContextValue, ErrorKind};
use fastgate_diag::{Diagnostic, codes::cli as code};

/// The diagnostic for a parser error at the command path `path`, such as `["config"]`, for the
/// command line `args`. A typo with a close match hints at the corrected command line.
pub(crate) fn diagnostic(err: &clap::Error, path: &[String], args: &[String]) -> Diagnostic {
    let at = command_line(path);
    let help = format!("{at} --help");
    match err.kind() {
        ErrorKind::InvalidSubcommand => {
            let word = context(err, ContextKind::InvalidSubcommand).unwrap_or_default();
            with_suggestion(
                Diagnostic::error(
                    &code::UNKNOWN_COMMAND,
                    format!("`{at}` has no command `{word}`"),
                ),
                suggestions(err, ContextKind::SuggestedSubcommand),
                |s| format!("{at} {s}"),
                |s| corrected(args, &word, s).unwrap_or_else(|| help.clone()),
            )
        }
        ErrorKind::UnknownArgument => {
            let word = context(err, ContextKind::InvalidArg).unwrap_or_default();
            if !word.starts_with('-') {
                let d = Diagnostic::error(
                    &code::USAGE,
                    format!("`{at}` takes no more arguments: `{word}` is extra"),
                );
                return with_details(d, err).next(help);
            }
            with_suggestion(
                Diagnostic::error(&code::UNKNOWN_FLAG, format!("`{at}` has no flag `{word}`")),
                suggestions(err, ContextKind::SuggestedArg),
                |s| s.to_owned(),
                |s| corrected(args, &word, s).unwrap_or_else(|| help.clone()),
            )
        }
        ErrorKind::MissingSubcommand | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
            let d = Diagnostic::error(&code::MISSING_COMMAND, format!("`{at}` needs a subcommand"));
            with_details(d, err).next(help)
        }
        _ => with_details(Diagnostic::error(&code::USAGE, first_line(err)), err).next(help),
    }
}

/// `fastgate` and the command path.
pub(crate) fn command_line(path: &[String]) -> String {
    std::iter::once("fastgate")
        .chain(path.iter().map(String::as_str))
        .collect::<Vec<_>>()
        .join(" ")
}

fn with_suggestion(
    d: Diagnostic,
    found: Vec<String>,
    show: impl Fn(&str) -> String,
    fixed: impl Fn(&str) -> String,
) -> Diagnostic {
    match found.first() {
        Some(s) => d
            .note(format!("the closest match is `{}`", show(s)))
            .next(fixed(s)),
        None => d.next(fixed("")),
    }
}

/// The command line with the first `word` after the program name replaced by `with`, or `None`
/// when there is no suggestion or the word is not one argument as typed.
fn corrected(args: &[String], word: &str, with: &str) -> Option<String> {
    if with.is_empty() {
        return None;
    }
    let at = args.iter().skip(1).position(|a| a == word)? + 1;
    let words = std::iter::once("fastgate".to_owned()).chain(
        args.iter()
            .enumerate()
            .skip(1)
            .map(|(i, a)| if i == at { with.to_owned() } else { quote(a) }),
    );
    Some(words.collect::<Vec<_>>().join(" "))
}

/// A word as a POSIX shell reads it back: bare when it is plain, else in single quotes.
pub(crate) fn quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_./=:,@%+".contains(c));
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', r"'\''"))
    }
}

fn context(err: &clap::Error, kind: ContextKind) -> Option<String> {
    match err.get(kind)? {
        ContextValue::String(s) => Some(s.clone()),
        ContextValue::Strings(v) => v.first().cloned(),
        _ => None,
    }
}

/// clap's suggestions, without the frame's hidden commands, whose names start with `__`: clap offers
/// hidden names too, and a hint must never lead to a command that crashes on purpose.
fn suggestions(err: &clap::Error, kind: ContextKind) -> Vec<String> {
    let all = match err.get(kind) {
        Some(ContextValue::String(s)) => vec![s.clone()],
        Some(ContextValue::Strings(v)) => v.clone(),
        _ => Vec::new(),
    };
    all.into_iter()
        .filter(|s| !s.split(' ').any(|w| w.starts_with("__")))
        .collect()
}

/// clap's own message, without its `error: ` prefix and without the usage and tip lines.
fn first_line(err: &clap::Error) -> String {
    let rendered = err.render().to_string();
    let line = rendered
        .lines()
        .next()
        .unwrap_or("the command line is wrong");
    line.strip_prefix("error: ").unwrap_or(line).to_owned()
}

fn with_details(d: Diagnostic, err: &clap::Error) -> Diagnostic {
    details(err).into_iter().fold(d, Diagnostic::note)
}

/// The lines of clap's message after the first: the missing argument, the allowed values, a tip,
/// and the usage line. Only the `For more information` line goes, because the hint replaces it.
fn details(err: &clap::Error) -> Vec<String> {
    err.render()
        .to_string()
        .lines()
        .skip(1)
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("For more information"))
        .map(|l| match l.strip_prefix("Usage: ") {
            Some(usage) => format!("usage: {usage}"),
            None => l.to_owned(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(s: &str) -> Vec<String> {
        s.split(' ').map(str::to_owned).collect()
    }

    #[test]
    fn a_typo_is_replaced_in_the_command_line() {
        let args = words("/bin/fastgate explian FG1001");
        assert_eq!(
            corrected(&args, "explian", "explain").as_deref(),
            Some("fastgate explain FG1001")
        );
    }

    fn error_of(cmd: clap::Command, args: &[&str]) -> Diagnostic {
        let err = cmd.try_get_matches_from(args).expect_err("a usage error");
        diagnostic(
            &err,
            &[],
            &args.iter().map(|a| (*a).to_owned()).collect::<Vec<_>>(),
        )
    }

    #[test]
    fn allowed_values_stay_in_the_notes() {
        let cmd = clap::Command::new("x").arg(
            clap::Arg::new("mode")
                .long("mode")
                .value_parser(["fast", "slow"]),
        );
        let d = error_of(cmd, &["x", "--mode", "medium"]);
        assert_eq!(d.code.id, "FG1001");
        assert!(d.cause.contains("medium"), "{}", d.cause);
        assert!(
            d.notes.iter().any(|n| n.contains("fast, slow")),
            "{:?}",
            d.notes
        );
    }

    #[test]
    fn a_missing_argument_is_named_in_the_notes() {
        let cmd = clap::Command::new("x").arg(clap::Arg::new("name").required(true));
        let d = error_of(cmd, &["x"]);
        assert_eq!(d.code.id, "FG1001");
        assert!(
            d.notes.iter().any(|n| n.contains("<name>")),
            "{:?}",
            d.notes
        );
    }

    #[test]
    fn an_extra_operand_is_usage_and_a_bad_flag_is_unknown_flag() {
        let cmd = || clap::Command::new("x").arg(clap::Arg::new("one"));
        let d = error_of(cmd(), &["x", "a", "b"]);
        assert_eq!(d.code.id, "FG1001");
        assert!(d.cause.contains("`b` is extra"), "{}", d.cause);
        assert_eq!(error_of(cmd(), &["x", "--nope"]).code.id, "FG1003");
    }

    #[test]
    fn odd_words_are_quoted() {
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), r"'it'\''s'");
        assert_eq!(quote("--json"), "--json");
    }
}
