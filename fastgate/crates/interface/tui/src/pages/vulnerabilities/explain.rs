//! What `?` says of the page, its lists and the selected row.

use super::keys::skipped;
use super::rows::Row;
use crate::cx::Cx;
use fastgate_status::Part;

pub(super) const ABOUT: &str = "See each checkout's last key check. It finds keys with a shape \
                                of their own, not passwords. The package check compares the \
                                versions of packages and of steps in CI files with public \
                                vulnerability lists on this machine.";

pub(super) const WORDS: &[(&str, &str)] = &[
    (
        "Leaked keys",
        "Projects can turn on the gate's key check. It finds keys with a shape of their own, \
         not passwords. You see the location. The key stays hidden.",
    ),
    (
        "Update",
        "One update can end several findings in a lockfile if the other packages allow it.",
    ),
    (
        "Raise",
        "The project may need to ask for a newer version of the named package to get the fix.",
    ),
    (
        "No fix yet",
        "No version is known to end the finding, so replace the package or accept the finding \
         until a date you choose.",
    ),
    (
        "Checked",
        "When a run, a gate or fastgate vulnerabilities read the project's files last. The \
         answer is by the lists as they are now, so a new finding shows without a run.",
    ),
    (
        "Loose",
        "The file gives only a part of a version, such as v4, or a branch, and some of the \
         versions it can mean are affected. It stops no gate. Write the whole version to know.",
    ),
    (
        "unknown",
        "Something could not be checked: a list was never read or is too old, a lockfile could \
         not be read, or a manifest has none. It never means that nothing is there.",
    ),
    (
        "Gate",
        "warns: no finding makes it red. A project sets a severity with fail-on, and then a \
         finding from it on makes the gate red, and anything unknown stops it.",
    ),
    (
        "accepted",
        "The project accepts the finding until a day, with a reason. Then it counts again.",
    ),
    (
        "Lists",
        "u reads them again from the internet, beside the view. fastgate does so by itself after \
         a run when they are old.",
    ),
    (
        "OSV",
        "The lists come from osv.dev, under CC BY 4.0 and CC0, cut down for fastgate.",
    ),
];

fn key_checks(cx: &Cx<'_>, mut say: impl FnMut(&str, String)) {
    let Some(Part::Read(checks)) = &cx.doc.secrets else {
        return;
    };
    for check in checks.checkouts.iter().filter(|c| cx.shows(&c.project)) {
        if skipped(check) == 0 && check.less_sure == 0 && check.more == 0 {
            continue;
        }
        let text = format!(
            "Key check in {}. Skipped {} binary, {} too large, {} left out by Betterleaks, \
             {} excluded and {} private. {} less sure and {} more findings not shown.",
            cx.facts.names.path(&check.root),
            check.binary,
            check.large,
            check.left_out,
            check.excluded,
            check.closed,
            check.less_sure,
            check.more,
        );
        say(&cx.facts.names.project(&check.project), text);
    }
}

pub(super) fn of(cx: &Cx<'_>, row: Option<&Row>) -> Vec<(String, String)> {
    let mut said = Vec::new();
    let mut say = |name: &str, text: String| said.push((name.to_owned(), text));
    match row {
        Some(Row::Finding(f)) if f.severity.is_none() => {
            say("Severity", "No source gives this finding one.".into());
        }
        Some(Row::Project(p)) => {
            for unknown in &p.unknown {
                let place = unknown.path.as_deref().unwrap_or("A list");
                let text = format!("{}: {}", unknown.why, unknown.settle);
                say(place, super::detail::sentence(&text));
            }
        }
        _ => {}
    }
    key_checks(cx, &mut say);
    let Ok(all) = cx.vulnerabilities() else {
        return said;
    };
    for list in &all.lists {
        let read = match list.refreshed_ms {
            Some(ms) => format!("Read {}.", cx.facts.time.ago(ms as i64)),
            None => "Never read here.".into(),
        };
        let failed = list.error.as_ref();
        let failed = failed.map(|why| format!(" The last try failed: {why}."));
        let name = format!("List of {}", list.language);
        say(&name, format!("{read}{}", failed.unwrap_or_default()));
    }
    said
}
