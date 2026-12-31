//! The box beside the list: what is wrong with one package and what to do, or how one project
//! stands.

use super::cells;
use super::rows::{Project, word};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Detail, Room};
use crate::say;
use crate::theme::Role;
use crate::widgets::details::{Part, Shown, command, fitted, lead};
use crate::widgets::{label, told};
use fastgate_status::{KnownVulnerability, NotKnown};
use ratatui::text::{Line, Span};

/// The columns of the names.
const NAMES: u16 = 12;
/// What lists a project's findings in its folder.
pub(super) const LISTS: &str = "fastgate vulnerabilities";

/// Where a person reads the advisory.
pub(super) fn link(f: &KnownVulnerability) -> Option<String> {
    let id = f.ids.first()?;
    Some(format!("https://osv.dev/vulnerability/{id}"))
}

pub(super) fn finding(cx: &Cx<'_>, f: &KnownVulnerability, room: Room) -> Detail {
    let t = cx.theme;
    let width = room.width;
    let said = |name: &str, text: &str| told(t, name, text, width, NAMES);
    let mut parts: Vec<Part> = vec![(0, lead(t, &format!("{} {}", f.package, f.version), width))];
    if let Some(meaning) = &f.named.stands_for {
        parts.push((1, said("Stands for", meaning)));
    }
    if !f.title.is_empty() {
        parts.push((2, crate::widgets::wrapped(t, Role::Text, &f.title, width)));
    }
    let severity = vec![t.span(cells::role(f), word(f))];
    parts.push((1, vec![label(t, "Severity", NAMES, severity)]));
    if !f.certain {
        let why = match f.loose {
            true => "Only some of the versions it stands for are affected.",
            false => "Nobody can say whether this version is affected.",
        };
        parts.push((1, said("", why)));
    }
    let fix = match &f.fixed {
        Some(fixed) => format!("{fixed} or later"),
        None if f.loose => "Write the whole version to know.".into(),
        None => "No fixed version is known.".into(),
    };
    parts.push((0, said("Fix", &fix)));
    let place = f.named.place.as_ref().map(|place| format!(", {place}"));
    let file = format!("{}{}", f.lockfile, place.unwrap_or_default());
    parts.push((3, said("Lockfile", &file)));
    if let Some(by) = f.by.as_ref().filter(|by| **by != f.package) {
        parts.push((2, said("Brought by", by)));
    }
    if f.development {
        parts.push((4, said("Needed", "only for development")));
    }
    if f.red {
        let red = vec![t.span(Role::Bad, "✗ red by this finding")];
        parts.push((1, vec![label(t, "Gate", NAMES, red)]));
    }
    if let Some(accepted) = &f.accepted {
        let state = match accepted.over {
            true => format!("until {}, so it counts again", accepted.until),
            false => format!("until {}", accepted.until),
        };
        parts.push((1, said("Accepted", &state)));
        parts.push((2, said("Because", &accepted.reason)));
    }
    if let [_, others @ ..] = f.ids.as_slice()
        && !others.is_empty()
    {
        parts.push((5, said("Also", &others.join(", "))));
    }
    if let Some(link) = link(f) {
        let shown = Shown::Command {
            text: &link,
            note: None,
        };
        parts.push((1, command(t, "Advisory", shown, width)));
    }
    let right = Line::from(cells::severity(cx, f));
    Detail::details(right, fitted(parts, room.rows.into()))
}

pub(super) fn unknown(cx: &Cx<'_>, u: &NotKnown, room: Room) -> Detail {
    let t = cx.theme;
    let name = u.path.as_deref().unwrap_or("A list");
    let shown = Shown::Command {
        text: LISTS,
        note: None,
    };
    let parts: Vec<Part> = vec![
        (0, lead(t, name, room.width)),
        (
            0,
            told(t, "Not known", &sentence(&u.why), room.width, NAMES),
        ),
        (
            0,
            told(t, "To settle", &sentence(&u.settle), room.width, NAMES),
        ),
        (2, command(t, "Check again", shown, room.width)),
    ];
    let right = Line::from(t.span(Role::Warn, fmt::UNKNOWN));
    Detail::details(right, fitted(parts, room.rows.into()))
}

pub(super) fn sentence(text: &str) -> String {
    format!(
        "{}.",
        say::first_up(text.trim_end_matches('.')).replace('`', "")
    )
}

pub(super) fn project(cx: &Cx<'_>, p: &Project, room: Room) -> Detail {
    let t = cx.theme;
    let width = room.width;
    let said = |name: &str, text: &str| told(t, name, text, width, NAMES);
    let found = match (p.open.all(), p.unknown.is_empty() && p.loose.is_empty()) {
        (0, true) => "nothing known".to_owned(),
        (0, false) => "nothing so far, but not everything is known".to_owned(),
        _ => p.open.words(),
    };
    let mut parts: Vec<Part> = vec![(0, lead(t, &p.name, width)), (0, said("Open", &found))];
    if p.aside > 0 {
        let aside = format!("{} accepted or only a notice", p.aside);
        parts.push((3, said("Aside", &aside)));
    }
    if !p.loose.is_empty() {
        let text = format!("{}: no whole version is given.", p.loose.join(", "));
        parts.push((1, said("Loose", &text)));
    }
    if let Some(first) = p.unknown.first() {
        let place = first.path.as_ref().map(|path| format!("{path}: "));
        let more = match p.unknown.len() - 1 {
            0 => String::new(),
            n => format!(" And {n} more."),
        };
        let place = place.unwrap_or_default();
        let text = format!("{place}{}.{more}", first.why);
        parts.push((0, said("Not known", &text)));
        parts.push((1, said("To settle", &sentence(&first.settle))));
    }
    let rule = match p.fail_on {
        Some(least) => format!("  from {} on", least.word()),
        None => "  no severity makes it red".into(),
    };
    let gate = vec![cells::gate(cx, p.verdict, p.fail_on), Span::raw(rule)];
    parts.push((1, vec![label(t, "Gate", NAMES, gate)]));
    let looked = format!("{}, {}", p.looked, cx.facts.time.ago(p.checked_ms));
    parts.push((2, said("Checked", &looked)));
    if !p.excluded.is_empty() {
        parts.push((2, said("Left out", &p.excluded.join(", "))));
    }
    if !p.not_checked.is_empty() {
        parts.push((2, said("Not checked", &p.not_checked.join(", "))));
    }
    let folder = cx.facts.names.path(&p.root);
    parts.push((4, said("Folder", &folder)));
    let shown = Shown::Command {
        text: LISTS,
        note: None,
    };
    parts.push((3, command(t, "In its folder", shown, width)));
    let right = Line::from(cells::gate(cx, p.verdict, p.fail_on));
    Detail::details(right, fitted(parts, room.rows.into()))
}
