//! Texts that programs wrote, as a person would see them: without colour codes and control
//! characters, which would shift the columns or make a line read as another one.

use fastgate_base::plain;
use fastgate_status::{CommandRun, Commands, FailureCause, SecretChecks, Vulnerabilities};

/// Cleans the texts that came out of a test: what failed, where and why. The commands to copy stay
/// as they are, because a changed command is another command.
pub(crate) fn commands(commands: &mut Commands) {
    runs(&mut commands.runs);
    cause_texts(&mut commands.causes).for_each(clean);
}

/// The same for runs that were read on their own.
pub(crate) fn runs(runs: &mut [CommandRun]) {
    failure_texts(runs).for_each(clean);
}

/// Cleans the texts of the public lists and the lockfiles.
pub(crate) fn vulnerabilities(found: &mut Vulnerabilities) {
    found_texts(found).for_each(clean);
}

pub(crate) fn secrets(checks: &mut SecretChecks) {
    for check in &mut checks.checkouts {
        clean(&mut check.project);
        clean(&mut check.root);
        if let Some(gap) = &mut check.unknown {
            clean(&mut gap.why);
            clean(&mut gap.way_out);
        }
        for key in &mut check.findings {
            let text = [
                &mut key.location,
                &mut key.rule,
                &mut key.sure,
                &mut key.place,
                &mut key.way_out,
            ];
            text.into_iter()
                .chain(&mut key.reason)
                .chain(&mut key.until)
                .for_each(clean);
        }
    }
}

/// A text that a page shows as it is, such as a name from another machine's export.
pub(crate) fn text(text: &str) -> String {
    let mut text = text.to_owned();
    clean(&mut text);
    text
}

fn clean(text: &mut String) {
    // Nearly every text is clean.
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
                .chain(&mut f.named.stands_for)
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
    use fastgate_status::Part;

    #[test]
    fn a_title_from_a_public_list_loses_its_control_characters() {
        let Part::Read(mut found) = story().vulnerabilities else {
            panic!("the story has packages");
        };
        let p = (found.projects.iter_mut().find(|p| !p.unknown.is_empty())).expect("an unknown");
        p.findings[0].title = "\u{1b}[31mruns\u{1b}[0m\tcode\r".into();
        p.unknown[0].why = "curl:\u{7} 503".into();
        vulnerabilities(&mut found);
        let p = (found.projects.iter().find(|p| !p.unknown.is_empty())).expect("an unknown");
        let texts = [&p.findings[0].title, &p.unknown[0].why];
        for text in texts {
            assert!(!plain::needs_cleaning(text), "{text:?}");
        }
    }

    #[test]
    fn a_cause_loses_its_colours_and_a_command_stays_as_it_is() {
        let Part::Read(mut c) = story().commands else {
            panic!("the story has commands");
        };
        c.causes[0].cause = vec![
            "\u{1b}[31mred\u{1b}[0m words".into(),
            "#x1B[31mE   expected 1\tgot 2#x1B[0m".into(),
            "plain".into(),
        ];
        c.causes[0].rerun = Some("fastgate run 'a\u{1b}b'".into());
        commands(&mut c);
        let read = ["red words", "E   expected 1    got 2", "plain"];
        assert_eq!(c.causes[0].cause, read);
        assert_eq!(
            c.causes[0].rerun.as_deref(),
            Some("fastgate run 'a\u{1b}b'")
        );
    }
}
