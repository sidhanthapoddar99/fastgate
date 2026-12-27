//! The machine's storage as the status document counts it, and the commands that clear it.

use crate::cx::Cx;
use crate::fmt;
use crate::pages::setup::Place;
use crate::theme::Role;
use crate::widgets;
use ratatui::text::Line;

/// What the document counts, by name.
pub(in crate::pages::setup) const FACTS: [&str; 3] =
    ["Build folders", "Room left", "Project storage"];

/// The commands that show or clear what fastgate keeps, with what each does.
pub(in crate::pages::setup) const COMMANDS: [(&str, &str); 4] = [
    (
        "fastgate cache status",
        "Shows passes and build folders. Disk shows project totals.",
    ),
    (
        "fastgate cache prune",
        "Previews cache cleanup, including idle Rust lanes.",
    ),
    (
        "fastgate cache prune --apply",
        "Clears eligible files and idle Rust lanes. Later runs may rebuild.",
    ),
    (
        "fastgate resources gc",
        "Ends the services of test runs that are over.",
    ),
];

pub(super) fn places() -> impl Iterator<Item = Place> {
    let facts = (0..FACTS.len()).map(Place::Fact);
    facts.chain((0..COMMANDS.len()).map(Place::Command))
}

/// The widest name in the box.
pub(in crate::pages::setup) fn widest() -> u16 {
    let names = FACTS.iter().copied().chain(COMMANDS.map(|c| c.0));
    let most = names.map(fmt::cells).max().unwrap_or(0);
    u16::try_from(most).unwrap_or(u16::MAX)
}

/// A fact's value, or `unknown` where the document could not count it.
pub(in crate::pages::setup) fn value(cx: &Cx<'_>, at: usize) -> Line<'static> {
    let t = cx.theme;
    let unknown = || Line::from(t.span(Role::Dim, "unknown"));
    match at {
        0 => match cx.builds() {
            Ok(builds) => {
                let more = if builds.unknown.is_empty() { "" } else { "+" };
                let count = builds.worktrees.len();
                let checkouts = if count == 1 { "checkout" } else { "checkouts" };
                let bytes = fmt::disk(builds.bytes);
                Line::raw(format!("{bytes}{more} in {count} {checkouts}"))
            }
            Err(gap) => Line::from(widgets::gap(t, &gap)),
        },
        2 => cx
            .storage()
            .and_then(|s| s.total_bytes)
            .map_or_else(unknown, |n| {
                Line::raw(format!("{} in fastgate's home · see Disk", fmt::disk(n)))
            }),
        _ => {
            let disks = cx.disks().ok();
            let home = disks.and_then(|d| d.folders.iter().find(|f| f.what == "home"));
            match home.and_then(|f| f.free) {
                Some(free) => Line::raw(format!("{} free on fastgate's disk", fmt::disk(free))),
                None => unknown(),
            }
        }
    }
}

/// A row: the fact or the command, then its value or what it does.
pub(in crate::pages::setup) fn cells(cx: &Cx<'_>, place: Place) -> Vec<Line<'static>> {
    let t = cx.theme;
    match place {
        Place::Fact(at) => vec![Line::raw(FACTS[at]), value(cx, at)],
        Place::Command(at) => {
            let (command, does) = COMMANDS[at];
            vec![
                Line::from(ratatui::text::Span::styled(command, t.bold())),
                Line::from(t.span(Role::Dim, does)),
            ]
        }
        _ => Vec::new(),
    }
}

/// What `/` looks in.
pub(in crate::pages::setup) fn find(cx: &Cx<'_>, place: Place) -> String {
    let lines = cells(cx, place);
    let words: Vec<String> = lines.iter().map(ToString::to_string).collect();
    format!("storage {}", words.join(" "))
}
