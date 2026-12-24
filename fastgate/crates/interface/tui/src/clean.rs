//! Texts that programs wrote, as a person would see them: without colour codes and control
//! characters, which would shift the columns or make a line read as another one.

use fastgate_base::plain;
use fastgate_status::{CommandRun, FailureCause, Part, Status, Vulnerabilities};

/// Cleans the texts of a document that came out of a test, what failed, where and why, and those
/// of the public lists and the lockfiles. The commands to copy stay as they are, because a changed
/// command is another command.
pub(crate) fn document(doc: &mut Status) {
    if let Some(Part::Read(commands)) = &mut doc.commands {
        failure_texts(&mut commands.runs).for_each(clean);
        cause_texts(&mut commands.causes).for_each(clean);
    }
    if let Some(Part::Read(window)) = &mut doc.runs_window {
        failure_texts(&mut window.runs).for_each(clean);
    }
    if let Some(Part::Read(found)) = &mut doc.vulnerabilities {
        found_texts(found).for_each(clean);
    }
}

/// A text that a page shows as it is, such as a name from another machine's export.
pub(crate) fn text(text: &str) -> String {
    let mut text = text.to_owned();
    clean(&mut text);
    text
}

fn clean(text: &mut String) {
    // Nearly every text is clean, and a document comes each second.
    if plain::needs_cleaning(text) {
        let mut out = String::with_capacity(text.len());
        plain::line(text, &mut out);
        *text = out;
    }
}

/// What a list's record, a lockfile, a project's config or a failed download wrote.
fn found_texts(v: &mut Vulnerabilities) -> impl Iterator<Item = &mut String> {
    let lists = v.lists.iter_mut().flat_map(|list| &mut list.error);
    let projects = v.projects.iter_mut().flat_map(|p| {
        let findings = p.findings.iter_mut().flat_map(|f| {
            let one = [
                &mut f.package,
                &mut f.version,
                &mut f.title,
                &mut f.lockfile,
            ];
            let one = one.into_iter().chain(&mut f.ids).chain(&mut f.fixed);
            one.chain(&mut f.by)
                .chain(f.accepted.iter_mut().map(|a| &mut a.reason))
        });
        let unknown = (p.unknown.iter_mut())
            .flat_map(|u| u.path.iter_mut().chain([&mut u.why, &mut u.settle]));
        let paths = p.excluded.iter_mut().chain(&mut p.not_checked);
        findings.chain(unknown).chain(paths).chain([&mut p.root])
    });
    lists.chain(projects)
}

fn failure_texts(runs: &mut [CommandRun]) -> impl Iterator<Item = &mut String> {
    let failures = runs.iter_mut().flat_map(|run| &mut run.failures);
    failures.flat_map(|f| {
        let one = f
            .case_id
            .iter_mut()
            .chain(&mut f.why)
            .chain(&mut f.location);
        one.chain(&mut f.cause).chain(&mut f.same_cases)
    })
}

fn cause_texts(causes: &mut [FailureCause]) -> impl Iterator<Item = &mut String> {
    causes.iter_mut().flat_map(|cause| {
        let one = cause.location.iter_mut().chain(&mut cause.cause);
        one.chain(&mut cause.cases)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::story;

    #[test]
    fn a_title_from_a_public_list_loses_its_control_characters() {
        let mut doc = story();
        let Some(Part::Read(found)) = &mut doc.vulnerabilities else {
            panic!("the story has packages");
        };
        let p = (found.projects.iter_mut().find(|p| !p.unknown.is_empty())).expect("an unknown");
        p.findings[0].title = "\u{1b}[31mruns\u{1b}[0m\tcode\r".into();
        p.unknown[0].why = "curl:\u{7} 503".into();
        document(&mut doc);
        let Some(Part::Read(found)) = &doc.vulnerabilities else {
            panic!("the story has packages");
        };
        let p = (found.projects.iter().find(|p| !p.unknown.is_empty())).expect("an unknown");
        let texts = [&p.findings[0].title, &p.unknown[0].why];
        for text in texts {
            assert!(!plain::needs_cleaning(text), "{text:?}");
        }
    }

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
