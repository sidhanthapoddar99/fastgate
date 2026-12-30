//! The large parts of a document. The reader reads each of them seldom, and gives the same read
//! again with every document until then. The view holds its own copy, cleaned and without the rows
//! that are hidden, and goes on with it, so a part is copied and cleaned only when it is new.

use crate::clean;
use fastgate_status::{
    Activity, Builds, CaseLists, Commands, Part, ProjectInsights, RunList, RunWindow, SecretChecks,
    Shared, Status, Vulnerabilities,
};

/// The parts as the reader gave them, to know them again in the next document.
#[derive(Debug, Default)]
pub(crate) struct Came {
    commands: Option<Shared<Commands>>,
    window: Option<Shared<RunWindow>>,
    of_project: Option<Shared<RunList>>,
    of_checkouts: Option<Shared<RunList>>,
    vulnerabilities: Option<Shared<Vulnerabilities>>,
    secrets: Option<Shared<SecretChecks>>,
    activity: Option<Shared<Activity>>,
    insights: Option<Shared<ProjectInsights>>,
    cases: Option<Shared<CaseLists>>,
    builds: Option<Shared<Builds>>,
}

impl Came {
    fn of(doc: &Status) -> Self {
        Self {
            commands: doc.commands.read().cloned(),
            window: doc.runs_window.as_ref().and_then(Part::read).cloned(),
            of_project: doc.project_runs.as_ref().and_then(Part::read).cloned(),
            of_checkouts: doc.checkout_runs.as_ref().and_then(Part::read).cloned(),
            vulnerabilities: doc.vulnerabilities.read().cloned(),
            secrets: doc.secrets.as_ref().and_then(Part::read).cloned(),
            activity: doc.activity.read().cloned(),
            insights: doc.insights.read().cloned(),
            cases: doc.timings.read().and_then(|t| t.cases.read()).cloned(),
            builds: doc.analytics.read().and_then(|a| a.builds.read()).cloned(),
        }
    }
}

/// Puts into `doc` the view's own copy of each part that came with the document before too, and
/// cleans the parts that are new. `before`: what came then, and the document the view holds of it,
/// with every row in its place.
pub(crate) fn settle(doc: &mut Status, before: Option<(&Came, &mut Status)>) -> Came {
    let came = Came::of(doc);
    let none = Came::default();
    let (was, mut held) = match before {
        Some((was, held)) => (was, Some(held)),
        None => (&none, None),
    };
    let old = held.as_deref_mut().and_then(commands);
    if let Some(new) = keep(commands(doc), was.commands.as_ref(), old) {
        clean::commands(new);
    }
    let old = held.as_deref_mut().and_then(window);
    if let Some(new) = keep(window(doc), was.window.as_ref(), old) {
        clean::runs(&mut new.runs);
    }
    let old = held.as_deref_mut().and_then(of_project);
    if let Some(new) = keep(of_project(doc), was.of_project.as_ref(), old) {
        clean::runs(&mut new.runs);
    }
    let old = held.as_deref_mut().and_then(of_checkouts);
    if let Some(new) = keep(of_checkouts(doc), was.of_checkouts.as_ref(), old) {
        clean::runs(&mut new.runs);
    }
    let old = held.as_deref_mut().and_then(vulnerabilities);
    if let Some(new) = keep(vulnerabilities(doc), was.vulnerabilities.as_ref(), old) {
        clean::vulnerabilities(new);
    }
    let old = held.as_deref_mut().and_then(secrets);
    if let Some(new) = keep(secrets(doc), was.secrets.as_ref(), old) {
        clean::secrets(new);
    }
    unchanged(doc, was, held);
    came
}

/// No program wrote a text of these.
fn unchanged(doc: &mut Status, was: &Came, mut held: Option<&mut Status>) {
    let old = held.as_deref_mut().and_then(activity);
    keep(activity(doc), was.activity.as_ref(), old);
    let old = held.as_deref_mut().and_then(insights);
    keep(insights(doc), was.insights.as_ref(), old);
    let old = held.as_deref_mut().and_then(cases);
    keep(cases(doc), was.cases.as_ref(), old);
    keep(builds(doc), was.builds.as_ref(), held.and_then(builds));
}

/// Puts what the view holds in the place of `new` when both are of one read. Gives `new` back when
/// it is another one.
fn keep<'a, T>(
    new: Option<&'a mut Shared<T>>,
    was: Option<&Shared<T>>,
    held: Option<&mut Shared<T>>,
) -> Option<&'a mut Shared<T>> {
    let new = new?;
    if let Some((was, held)) = was.zip(held)
        && Shared::same(was, new)
    {
        std::mem::swap(new, held);
        return None;
    }
    Some(new)
}

fn commands(doc: &mut Status) -> Option<&mut Shared<Commands>> {
    doc.commands.read_mut()
}

fn window(doc: &mut Status) -> Option<&mut Shared<RunWindow>> {
    doc.runs_window.as_mut()?.read_mut()
}

fn of_project(doc: &mut Status) -> Option<&mut Shared<RunList>> {
    doc.project_runs.as_mut()?.read_mut()
}

fn of_checkouts(doc: &mut Status) -> Option<&mut Shared<RunList>> {
    doc.checkout_runs.as_mut()?.read_mut()
}

fn vulnerabilities(doc: &mut Status) -> Option<&mut Shared<Vulnerabilities>> {
    doc.vulnerabilities.read_mut()
}

fn secrets(doc: &mut Status) -> Option<&mut Shared<SecretChecks>> {
    doc.secrets.as_mut()?.read_mut()
}

fn activity(doc: &mut Status) -> Option<&mut Shared<Activity>> {
    doc.activity.read_mut()
}

fn insights(doc: &mut Status) -> Option<&mut Shared<ProjectInsights>> {
    doc.insights.read_mut()
}

pub(crate) fn cases(doc: &mut Status) -> Option<&mut Shared<CaseLists>> {
    doc.timings.read_mut()?.cases.read_mut()
}

pub(crate) fn builds(doc: &mut Status) -> Option<&mut Shared<Builds>> {
    doc.analytics.read_mut()?.builds.read_mut()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Stage, story};

    fn says(doc: &mut Status, cause: &str) {
        commands(doc).expect("the story has commands").causes[0].cause = vec![cause.into()];
    }

    fn said(doc: &Status) -> &[String] {
        &doc.commands.read().expect("commands").causes[0].cause
    }

    #[test]
    fn a_part_is_copied_and_cleaned_only_when_it_is_new() {
        let red = "\u{1b}[31mred\u{1b}[0m";
        let mut read = story();
        says(&mut read, red);
        let mut held = read.clone();
        let came = settle(&mut held, None);
        assert_eq!(said(&held), ["red"]);
        assert_eq!(said(&read), [red], "the reader keeps its own");
        let own = held.commands.read().expect("commands").clone();
        // The next second of the same reads.
        let mut next = read.clone();
        next.at_ms += 1_000;
        let came = settle(&mut next, Some((&came, &mut held)));
        let now = next.commands.read().expect("commands");
        assert!(Shared::same(&own, now), "the view goes on with its copy");
        assert_eq!(next.activity, read.activity);
        // Another read, and one that failed.
        let mut later = read.clone();
        says(&mut later, "\u{1b}[34mblue\u{1b}[0m");
        let came = settle(&mut later, Some((&came, &mut next)));
        assert_eq!(said(&later), ["blue"]);
        let mut locked = read;
        locked.commands = Part::Unknown {
            why: "the store is locked".into(),
        };
        settle(&mut locked, Some((&came, &mut later)));
        assert_eq!(locked.commands.why(), Some("the store is locked"));
    }

    #[test]
    fn a_read_that_comes_again_keeps_what_is_hidden_and_what_is_shown() {
        let rows = |s: &mut Stage| {
            let app = s.app();
            let read = app.cx().expect("a document").activity().ok().cloned();
            read.expect("the story has its activity")
        };
        let doc = story();
        let mut s = Stage::new(doc.clone());
        s.press("7");
        let hidden = rows(&mut s);
        s.document(doc.clone());
        assert_eq!(rows(&mut s), hidden);
        s.press("n");
        let shown = rows(&mut s);
        assert_ne!(shown, hidden, "now with the narrowed runs");
        s.document(doc);
        assert_eq!(rows(&mut s), shown);
        s.press("n");
        assert_eq!(rows(&mut s), hidden);
    }
}
