//! A command as a person reads it: each word in the colour of what it is, on every line that it
//! wraps over.

use super::{plain, wrapped};
use crate::theme::{Role, Theme};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

/// What a word of a command is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    /// What the shell starts, and the signs between two commands.
    Program,
    /// What the program is asked to do, such as `run`.
    Verb,
    /// A target, a folder or another plain word.
    Word,
    Flag,
    /// What a flag is given.
    Value,
}

/// fastgate's flags that take the next word. Of a flag that is not here, the next word reads as a
/// plain one.
const VALUED: [&str; 26] = [
    "--filter",
    "--case",
    "--changed",
    "--delta",
    "--exact",
    "--git",
    "--test-target",
    "--slowest",
    "--runs",
    "--run",
    "--threads",
    "--memory",
    "--max-threads",
    "--max-memory",
    "--max-output",
    "--case-limit",
    "--limit",
    "--tier",
    "--budget",
    "--timeout",
    "--set",
    "--config",
    "--config-dir",
    "--worktree",
    "--dir",
    "-C",
];

impl Part {
    /// Without colour, bold and dim tell what the shell starts and the flags from the rest.
    fn style(self, t: &Theme) -> Style {
        match self {
            Self::Program => t.style(Role::Accent).add_modifier(Modifier::BOLD),
            Self::Verb => t.bold(),
            Self::Word => t.style(Role::Text),
            Self::Flag if t.is_plain() => t.style(Role::Dim).add_modifier(Modifier::DIM),
            Self::Flag => t.style(Role::Dim),
            Self::Value => t.style(Role::Info),
        }
    }
}

/// The command in lines of at most `width` cells, broken at its words, so no part of it is cut.
pub(crate) fn coloured(t: &Theme, command: &str, width: u16) -> Vec<Line<'static>> {
    let words = parts(command).into_iter();
    // The lines hold every sign of the command but the spaces it was broken at, so each sign
    // finds its colour by its place among the signs that are no space.
    let mut looks = words.flat_map(|(part, word)| {
        let signs = word.chars().filter(|c| !c.is_whitespace());
        signs.map(move |_| part.style(t))
    });
    let mut coloured = |line: Line<'static>| {
        let mut spans: Vec<Span<'static>> = Vec::new();
        for sign in plain(&line.spans).chars() {
            let last = spans.last_mut();
            let style = match sign.is_whitespace() {
                true => last.as_ref().map(|span| span.style),
                false => looks.next(),
            };
            let style = style.unwrap_or_default();
            match last.filter(|span| span.style == style) {
                Some(span) => span.content.to_mut().push(sign),
                None => spans.push(Span::styled(sign.to_string(), style)),
            }
        }
        Line::from(spans)
    };
    let lines = wrapped(t, Role::Text, command, width).into_iter();
    lines.map(&mut coloured).collect()
}

/// The words of a command, each with what it is. A flag and what `=` gives it are two parts.
fn parts(command: &str) -> Vec<(Part, &str)> {
    let mut parts = Vec::new();
    // What the next plain word is, and whether the last word was a flag that takes one.
    let (mut plain, mut valued) = (Part::Program, false);
    for word in words(command) {
        if std::mem::take(&mut valued) {
            parts.push((Part::Value, word));
        } else if matches!(word, "&&" | "||" | "|" | ";") {
            parts.push((Part::Program, word));
            plain = Part::Program;
        } else if word.starts_with('-') {
            let ends = word.find('=').map_or(word.len(), |at| at + 1);
            let (flag, value) = word.split_at(ends);
            parts.extend([(Part::Flag, flag), (Part::Value, value)]);
            valued = VALUED.contains(&word);
        } else {
            parts.push((plain, word));
            plain = match plain {
                Part::Program if word != "cd" => Part::Verb,
                _ => Part::Word,
            };
        }
    }
    parts
}

/// The command at its spaces, as a shell takes it apart: a space in quotes or after `\` is part of
/// its word. The words keep their quotes.
fn words(command: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let (mut start, mut quote, mut escaped) = (None, None, false);
    for (at, sign) in command.char_indices() {
        if sign.is_whitespace() && quote.is_none() && !escaped {
            words.extend(start.take().map(|from: usize| &command[from..at]));
            continue;
        }
        start = start.or(Some(at));
        match sign {
            _ if escaped => escaped = false,
            '\\' if quote != Some('\'') => escaped = true,
            '\'' | '"' if quote.is_none() => quote = Some(sign),
            _ if quote == Some(sign) => quote = None,
            _ => {}
        }
    }
    words.extend(start.map(|from| &command[from..]));
    words
}

#[cfg(test)]
mod tests {
    use super::Part::{Flag, Program, Value, Verb, Word};
    use super::*;
    use crate::theme::Scheme;

    fn split(command: &str) -> Vec<(Part, &str)> {
        let parts = parts(command).into_iter();
        parts.filter(|(_, text)| !text.is_empty()).collect()
    }

    #[test]
    fn a_command_splits_into_its_program_verb_targets_flags_and_values() {
        assert_eq!(
            split("fastgate run --no-fail-fast cli --filter 'a b' --tier=fast web"),
            [
                (Program, "fastgate"),
                (Verb, "run"),
                (Flag, "--no-fail-fast"),
                (Word, "cli"),
                (Flag, "--filter"),
                (Value, "'a b'"),
                (Flag, "--tier="),
                (Value, "fast"),
                (Word, "web"),
            ]
        );
    }

    #[test]
    fn both_commands_of_a_line_have_their_program_and_a_folder_is_no_verb() {
        assert_eq!(
            split("cd '/srv/my shop' && fastgate -C sub gate"),
            [
                (Program, "cd"),
                (Word, "'/srv/my shop'"),
                (Program, "&&"),
                (Program, "fastgate"),
                (Flag, "-C"),
                (Value, "sub"),
                (Verb, "gate"),
            ]
        );
    }

    #[test]
    fn quotes_and_escapes_keep_their_spaces_and_an_open_quote_ends_with_the_text() {
        assert_eq!(words(r"a 'b  c' d\ e"), ["a", "'b  c'", r"d\ e"]);
        assert_eq!(words(r#""x \" y"  z"#), [r#""x \" y""#, "z"]);
        assert_eq!(words(r"'it'\''s one' two"), [r"'it'\''s one'", "two"]);
        assert_eq!(words("say 'never closed"), ["say", "'never closed"]);
        assert!(words("  ").is_empty());
    }

    #[test]
    fn a_wrapped_command_keeps_its_colours_on_every_line() {
        let t = Theme::exact(Scheme::Violet);
        let said = |width| -> Vec<Vec<(String, Style)>> {
            let lines = coloured(&t, "fastgate run cli --filter 'one two' --all", width);
            let spans = |line: Line<'static>| {
                let spans = line.spans.into_iter();
                spans
                    .map(|s| (s.content.trim().to_owned(), s.style))
                    .collect()
            };
            lines.into_iter().map(spans).collect()
        };
        let as_a = |part: Part, text: &str| (text.to_owned(), part.style(&t));
        assert_eq!(
            said(26),
            [
                vec![
                    as_a(Program, "fastgate"),
                    as_a(Verb, "run"),
                    as_a(Word, "cli"),
                    as_a(Flag, "--filter"),
                ],
                vec![as_a(Value, "'one two'"), as_a(Flag, "--all")],
            ]
        );
        // A word longer than a line, and a value broken at its own space.
        assert_eq!(said(6)[1], [as_a(Program, "te"), as_a(Verb, "run")]);
        assert_eq!(
            said(6)[5..7],
            [[as_a(Value, "'one")], [as_a(Value, "two'")]]
        );
    }

    #[test]
    fn every_theme_tells_the_parts_apart_and_bold_and_dim_do_without_colour() {
        let all = [Program, Verb, Word, Flag, Value];
        for scheme in Scheme::ALL {
            let t = Theme::exact(scheme);
            for (at, part) in all.iter().enumerate() {
                for other in &all[at + 1..] {
                    assert_ne!(
                        part.style(&t),
                        other.style(&t),
                        "{scheme:?} {part:?} {other:?}"
                    );
                }
            }
        }
        let t = Theme::plain(Scheme::Violet);
        let has = |part: Part, m: Modifier| part.style(&t).add_modifier.contains(m);
        assert!(has(Program, Modifier::BOLD) && has(Verb, Modifier::BOLD));
        assert!(has(Flag, Modifier::DIM));
        assert!(!has(Value, Modifier::BOLD) && !has(Value, Modifier::DIM));
    }
}
