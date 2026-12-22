//! The Updates rows at the end of Global's General box: whether fastgate looks once a day, a look
//! now, and the install of what it found.

use crate::catalogue::Entry;
use crate::cx::{Cx, Width};
use crate::pages::setup::{Place, Setup, Shelf};
use crate::theme::Role;
use crate::updates::Upgrade;
use crate::{fmt, say};
use ratatui::text::Line;

pub(in crate::pages::setup) const HEADING: &str = "Updates";
/// The setting of the first row.
const KEY: &str = "general.check-updates";
pub(in crate::pages::setup) const DAILY: &str = "Check once a day";
const LOOK: &str = "Check for updates now";
const INSTALL: &str = "Install update";

/// What copies each row's work into a shell, and what it does.
pub(in crate::pages::setup) const LOOKS: (&str, &str) = (
    "fastgate update --check",
    "Looks now for a release newer than the one in use, and installs nothing.",
);
pub(in crate::pages::setup) const INSTALLS: (&str, &str) = (
    "fastgate update",
    "Downloads the newest release, checks it and puts it in the place of the one in use. The \
     view uses it once it is opened again.",
);

/// Whether the entry is the first of the Updates rows. The other pages list it as the setting it
/// is.
pub(in crate::pages::setup) fn is_daily(shelf: Shelf, entry: &Entry) -> bool {
    shelf == Shelf::Machine && entry.key == KEY
}

/// Where a row stands in Global's General box: the Updates rows last, in their order.
pub(super) fn rank(setup: &Setup, place: Place) -> u8 {
    match place {
        Place::Entry(at) if is_daily(setup.shelf, &setup.entries[at]) => 1,
        Place::Look => 2,
        Place::Install => 3,
        _ => 0,
    }
}

/// `● on`, its sign green, or `○ off`, dim, from the value in force.
pub(in crate::pages::setup) fn switch(cx: &Cx<'_>, entry: &Entry) -> Line<'static> {
    let t = cx.theme;
    match entry.in_force().as_ref().map(|held| held.value.trim()) {
        Some("true") => Line::from(vec![t.span(Role::Ok, "● "), t.span(Role::Text, "on")]),
        Some("false") => Line::from(t.span(Role::Dim, "○ off")),
        _ => Line::from(t.span(Role::Dim, fmt::UNKNOWN)),
    }
}

/// A row's name, and how it stands: its colour, and its words from the most to the fewest.
struct Told {
    name: &'static str,
    role: Role,
    words: Vec<String>,
}

fn look(upgrade: &Upgrade) -> Told {
    let have = match upgrade {
        Upgrade::NotAsked | Upgrade::Asked | Upgrade::Looking(_) => None,
        Upgrade::Known(known) | Upgrade::Installing { known, .. } => Some(&known.have),
        Upgrade::Installed { found, .. } => Some(&found.have),
    };
    let words = have.map_or_else(
        || vec!["looking…".to_owned()],
        |have| vec![format!("you have {have}"), have.clone()],
    );
    Told {
        name: LOOK,
        role: Role::Text,
        words,
    }
}

fn install(upgrade: &Upgrade) -> Told {
    let (role, words) = match upgrade {
        Upgrade::NotAsked | Upgrade::Asked => (Role::Dim, vec!["not known yet".to_owned()]),
        Upgrade::Installing { version, .. } => (
            Role::Text,
            vec![format!("installing {version}…"), "installing…".to_owned()],
        ),
        Upgrade::Installed { found, .. } => (
            Role::Ok,
            vec![
                format!("{} installed", found.version),
                "installed".to_owned(),
            ],
        ),
        Upgrade::Known(known) | Upgrade::Looking(known) => match (&known.cannot, &known.newer) {
            (Some(_), _) => (Role::Dim, vec!["cannot update".to_owned()]),
            (None, Some(version)) => (Role::Ok, vec![format!("{version} is out")]),
            (None, None) => (
                Role::Dim,
                vec!["no update found".to_owned(), "none found".to_owned()],
            ),
        },
    };
    Told {
        name: INSTALL,
        role,
        words,
    }
}

fn told(cx: &Cx<'_>, place: Place) -> Told {
    match place {
        Place::Install => install(cx.upgrade),
        _ => look(cx.upgrade),
    }
}

/// The cells each row's name and words want. A small list keeps its columns as they are, so the
/// names stay whole, and its rows take their fewest words where the rest has no room.
pub(in crate::pages::setup) fn wants(cx: &Cx<'_>) -> [(usize, usize); 2] {
    [Place::Look, Place::Install].map(|place| {
        let told = told(cx, place);
        let words = match cx.width {
            Width::Compact => told.words.last(),
            _ => told.words.first(),
        };
        (fmt::cells(told.name), words.map_or(0, |w| fmt::cells(w)))
    })
}

/// A row in the settings' columns. Why this copy cannot be updated takes the last one, cut to
/// its room; Enter says it whole.
pub(in crate::pages::setup) fn cells(
    cx: &Cx<'_>,
    place: Place,
    widths: &[u16],
) -> Vec<Line<'static>> {
    let t = cx.theme;
    let room = |at: usize| widths.get(at).copied().map_or(0, usize::from);
    let told = told(cx, place);
    // An install that has nothing to do steps back whole.
    let name = match told.role {
        Role::Dim => Role::Dim,
        _ => Role::Text,
    };
    let mut row = vec![
        Line::from(t.span(name, told.name)),
        Line::from(t.span(told.role, say::fitting(&told.words, room(1)))),
    ];
    row.resize(widths.len().max(2), Line::default());
    let why = cx.upgrade.known().and_then(|known| known.cannot.as_ref());
    if let (Place::Install, Some(why), 3..) = (place, why, widths.len()) {
        let last = widths.len() - 1;
        row[last] = Line::from(t.span(Role::Dim, fmt::fit(why, room(last))));
    }
    row
}

/// What `/` looks in.
pub(super) fn find(cx: &Cx<'_>, place: Place) -> String {
    let told = told(cx, place);
    format!("{HEADING} {} {}", told.name, told.words[0])
}

/// What `?` says of the row.
pub(in crate::pages::setup) fn explain(cx: &Cx<'_>, place: Place) -> Vec<(String, String)> {
    let (command, does) = match place {
        Place::Install => INSTALLS,
        _ => LOOKS,
    };
    let mut said = vec![
        ("Runs".to_owned(), command.to_owned()),
        ("What it does".to_owned(), does.to_owned()),
    ];
    let why = cx.upgrade.known().and_then(|known| known.cannot.clone());
    said.extend(why.map(|why| ("Not here".to_owned(), why)));
    said
}
