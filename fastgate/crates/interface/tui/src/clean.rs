//! Texts that programs wrote, as a person would see them: without colour codes and control
//! characters, which would shift the columns or make a line read as another one.

use fastgate_base::plain;
use fastgate_status::{Commands, Part, Status};

/// Cleans the texts of a document that came out of a test: what failed, where and why. The
/// commands to copy stay as they are, because a changed command is another command.
pub(crate) fn document(doc: &mut Status) {
    let Some(Part::Read(commands)) = &mut doc.commands else {
        return;
    };
    for text in texts(commands) {
        // Nearly every text is clean, and a document comes each second.
        if plain::needs_cleaning(text) {
            let mut out = String::with_capacity(text.len());
            plain::line(text, &mut out);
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
