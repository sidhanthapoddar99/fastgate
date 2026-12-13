//! Texts that programs wrote, as a person would see them: without colour codes and control
//! characters, which would shift the columns or make a line read as another one.

use fastgate_status::{Commands, Part, Status};

/// How some test runners write the start of a colour code into a report that cannot hold it.
const SPELLED: &str = "#x1B[";

/// Cleans the texts of a document that came out of a test: what failed, where and why. The
/// commands to copy stay as they are, because a changed command is another command.
pub(crate) fn document(doc: &mut Status) {
    let Some(Part::Read(commands)) = &mut doc.commands else {
        return;
    };
    for text in texts(commands) {
        if dirty(text) {
            let mut out = String::with_capacity(text.len());
            line(text, &mut out);
            *text = out;
        }
    }
}

fn texts(c: &mut Commands) -> impl Iterator<Item = &mut String> {
    let failures = c.runs.iter_mut().flat_map(|run| &mut run.failures);
    let failures = failures.flat_map(|f| {
        let one = f
            .case_id
            .iter_mut()
            .chain(&mut f.why)
            .chain(&mut f.location);
        one.chain(&mut f.cause).chain(&mut f.same_cases)
    });
    let causes = c.causes.iter_mut().flat_map(|cause| {
        let one = cause.location.iter_mut().chain(&mut cause.cause);
        one.chain(&mut cause.cases)
    });
    failures.chain(causes)
}

/// Nearly every text is clean, and a document comes each second.
fn dirty(text: &str) -> bool {
    text.contains(SPELLED) || text.chars().any(|c| c.is_control() || turns(c))
}

/// Marks that turn the direction of text can make a line read as another one.
fn turns(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// Adds the line as a person would see it: without escape codes and control characters, a tab as
/// spaces, and of a line that was written over only what was left standing.
pub(crate) fn line(line: &str, out: &mut String) {
    let spelled = line.replace(SPELLED, "\u{1b}[");
    let last = spelled.split('\r').rfind(|part| !part.is_empty());
    let mut chars = last.unwrap_or("").chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => skip_code(&mut chars),
            '\t' => out.push_str("    "),
            c if turns(c) => {}
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
}

/// Goes past one escape code, whose first sign was taken.
fn skip_code(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    match chars.next() {
        // Ends with a letter or a sign such as `~`.
        Some('[') => {
            chars.find(|c| ('\u{40}'..='\u{7e}').contains(c));
        }
        // A title, a link or a copy: ends with a bell, or with an escape and a backslash.
        Some(']' | 'P' | '_' | '^' | 'X') => {
            while let Some(c) = chars.next() {
                if c == '\u{7}' {
                    return;
                }
                if c == '\u{1b}' {
                    chars.next_if_eq(&'\\');
                    return;
                }
            }
        }
        // Between these and the last sign stands one more.
        Some(' '..='/') => {
            chars.next();
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::story;

    #[test]
    fn a_cause_loses_its_colours_and_a_command_stays_as_it_is() {
        let mut doc = story();
        let Some(Part::Read(c)) = &mut doc.commands else {
            panic!("the story has commands");
        };
        c.causes[0].cause = vec![
            "\u{1b}[31mred\u{1b}[0m words".into(),
            "#x1B[31mE   expected 1\tgot 2#x1B[0m".into(),
            "plain".into(),
        ];
        c.causes[0].rerun = Some("fastgate run 'a\u{1b}b'".into());
        document(&mut doc);
        let Some(Part::Read(c)) = &doc.commands else {
            panic!("the story has commands");
        };
        let read = ["red words", "E   expected 1    got 2", "plain"];
        assert_eq!(c.causes[0].cause, read);
        assert_eq!(
            c.causes[0].rerun.as_deref(),
            Some("fastgate run 'a\u{1b}b'")
        );
    }
}
