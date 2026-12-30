//! Leaked keys across the visible checkouts. No row contains a key or its fingerprint.

use super::PROJECT;
use super::rows::{Row, ordered};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::{Column, Detail, Item, Room, RowKey, Section, Sort};
use crate::say;
use crate::theme::Role;
use crate::widgets::details::{fitted, lead};
use crate::widgets::{dash, wrapped};
use fastgate_status::{CheckedKeys, KeyGap, LeakedKey, Part};
use ratatui::text::Line;
use std::collections::BTreeSet;

const LOCATION: &str = "Location";
const RULE: &str = "Rule";
const SURE: &str = "Sure";
const PLACE: &str = "Where";
const OWNER: &str = "Key project";

pub(super) struct Keys {
    pub(super) count: usize,
    pub(super) note: String,
    place_width: u16,
}

pub(super) struct Key {
    pub(super) project: Option<String>,
    folder: String,
    what: What,
}

enum What {
    Found(LeakedKey),
    Gap(KeyGap),
}

impl Keys {
    pub(super) fn rows(cx: &Cx<'_>, rows: &mut Vec<Row>) -> Self {
        let checks = match &cx.doc.secrets {
            Some(Part::Read(checks)) => &checks.checkouts,
            Some(part) if part.is_coming() => {
                return Self {
                    count: 0,
                    note: "Reading key checks…".into(),
                    place_width: 14,
                };
            }
            other => {
                let why = other.as_ref().and_then(Part::why);
                let gap = KeyGap {
                    why: crate::clean::text(why.unwrap_or("this document has no key checks")),
                    way_out: "Run fastgate secrets in the checkout.".into(),
                };
                rows.push(Key::row(None, What::Gap(gap)));
                return Self {
                    count: 1,
                    note: "not checked".into(),
                    place_width: 14,
                };
            }
        };
        let mut enabled = BTreeSet::new();
        let mut totals = Totals::default();
        for check in checks {
            enabled.insert(&check.project);
            if cx.shows(&check.project) {
                totals.add(check, rows);
            }
        }
        Self {
            count: rows.len(),
            note: totals.note(enabled.len(), rows.is_empty()),
            place_width: totals.place_width.max(14),
        }
    }

    pub(super) fn section(&self, cx: &Cx<'_>) -> Section {
        let wide = !cx.short && cx.scope.opened() && cx.wide >= 86;
        let cells = if wide { cx.wide } else { cx.list };
        let place = self.place_width.min(cells.saturating_sub(19)).min(28);
        let mut columns = Vec::new();
        // In a project its name is already in the title. Keep the whole place before repeating it.
        if cells >= 50 + place || !cx.scope.opened() {
            columns.push(Column::left(OWNER, (cells / 7).min(20)).headed(PROJECT));
        }
        columns.extend([
            Column::rest(LOCATION),
            Column::left(RULE, (cells / 6).min(24)),
            Column::left(SURE, if cells >= 84 { 11 } else { 4 }),
            Column::left(PLACE, place),
        ]);
        Section {
            wide,
            share: Some(40),
            left_out: Some(self.note.clone()),
            ..Section::new(Some("Leaked keys".into()), true, columns)
        }
    }

    /// Without rows the note fits on the first box of packages.
    pub(super) fn quiet(&self, cx: &Cx<'_>, section: &mut Section) {
        if self.count == 0 {
            let title = section.title.as_deref().unwrap_or_default();
            let room = usize::from(cx.list).saturating_sub(fmt::cells(title) + 5);
            let text = match &section.left_out {
                Some(other) => format!("{} · {other}", self.note),
                None => self.note.clone(),
            };
            section.left_out = Some(say::fitting(&[text.as_str(), &self.note], room));
        }
    }
}

pub(super) fn skipped(check: &CheckedKeys) -> usize {
    check.excluded + check.binary + check.large + check.left_out + check.closed
}

#[derive(Default)]
struct Totals {
    checked: usize,
    more: usize,
    skipped: usize,
    less_sure: usize,
    place_width: u16,
}

impl Totals {
    fn add(&mut self, check: &CheckedKeys, rows: &mut Vec<Row>) {
        self.checked += 1;
        self.more += check.more;
        self.skipped += skipped(check);
        self.less_sure += check.less_sure;
        let row = |what| Key::row(Some(check), what);
        for key in &check.findings {
            let width = u16::try_from(fmt::cells(&key.place)).unwrap_or(u16::MAX);
            self.place_width = self.place_width.max(width);
            rows.push(row(What::Found(key.clone())));
        }
        if let Some(gap) = &check.unknown {
            rows.push(row(What::Gap(gap.clone())));
        }
    }

    fn note(&self, enabled: usize, quiet: bool) -> String {
        if enabled == 0 {
            return "Key checks off · 0 projects".into();
        }
        let on = fmt::count(enabled as u64, "project", "projects");
        let mut note = match (quiet, self.checked) {
            (true, 0) => format!("Key checks on in {on}"),
            (true, _) if self.skipped > 0 || self.less_sure > 0 => {
                format!("Keys · {enabled} on")
            }
            (true, _) => format!("No leaked keys · on in {on}"),
            _ => format!("On in {on}"),
        };
        if self.more > 0 {
            note.push_str(&format!(" · {} more", self.more));
        }
        if self.skipped > 0 {
            note.push_str(&format!(" · {} skipped", self.skipped));
        }
        if self.less_sure > 0 {
            note.push_str(&format!(" · {} less sure", self.less_sure));
        }
        note
    }
}

impl Key {
    fn row(check: Option<&CheckedKeys>, what: What) -> Row {
        Row::Key(Box::new(Self {
            project: check.map(|c| c.project.clone()),
            folder: check.map(|c| c.root.clone()).unwrap_or_default(),
            what,
        }))
    }

    pub(super) fn item(&self, at: usize, sorts: &[Sort]) -> Item {
        let project = self.project.as_deref().unwrap_or_default();
        let (id, words) = match &self.what {
            What::Found(key) => {
                let reason = key.reason.as_deref().unwrap_or_default();
                let id = format!("{}:{}:{}", key.location, key.rule, key.place);
                (id, format!("{} {reason}", key.sure))
            }
            What::Gap(gap) => ("gap".into(), format!("not checked {}", gap.why)),
        };
        Item {
            key: RowKey(format!("leak:{project}:{}:{id}:{at}", self.folder)),
            group: 0,
            find: format!("{project} {id} {words}").to_lowercase(),
            vals: ordered(at, sorts),
        }
    }

    pub(super) fn cell(&self, cx: &Cx<'_>, column: &str, width: u16) -> Line<'static> {
        let t = cx.theme;
        if column == OWNER {
            return match &self.project {
                Some(project) => say::project(cx, project),
                None => Line::from(dash(t)),
            };
        }
        match (&self.what, column) {
            (What::Gap(gap), LOCATION) => Line::raw(gap.why.clone()),
            (What::Gap(_), PLACE) => Line::from(t.span(Role::Warn, "not checked")),
            (What::Gap(_), _) => Line::from(dash(t)),
            (What::Found(f), LOCATION) => Line::raw(say::tail(&f.location, width.into())),
            (What::Found(f), RULE) if f.reason.is_some() => {
                Line::from(t.span(Role::Dim, format!("accepted · {}", f.rule)))
            }
            (What::Found(f), RULE) => Line::raw(f.rule.clone()),
            (What::Found(f), SURE) => Line::raw(confidence(f, width)),
            (What::Found(f), _) => Line::from(t.span(role(f), f.place.clone())),
        }
    }

    pub(super) fn detail(&self, cx: &Cx<'_>, room: Room) -> Detail {
        let t = cx.theme;
        let say = |text: &str| wrapped(t, Role::Text, text, room.width);
        let (right, mut parts) = match &self.what {
            What::Gap(gap) => (
                t.span(Role::Warn, "not checked"),
                vec![(0, lead(t, &gap.why, room.width)), (1, say(&gap.way_out))],
            ),
            What::Found(f) => {
                let what = format!("{} · {} confidence", f.rule, f.sure);
                let mut parts = vec![
                    (0, lead(t, &f.location, room.width)),
                    (2, say(&what)),
                    (0, say(&f.way_out)),
                ];
                if let Some(reason) = &f.reason {
                    let until = f.until.as_ref().map(|day| format!(" until {day}"));
                    let until = until.unwrap_or_default();
                    parts.insert(1, (0, say(&format!("Accepted{until} because {reason}"))));
                }
                (t.span(role(f), f.place.clone()), parts)
            }
        };
        parts.push((4, say(&cx.facts.names.path(&self.folder))));
        Detail::details(Line::from(right), fitted(parts, room.rows.into()))
    }
}

fn role(key: &LeakedKey) -> Role {
    match &key.reason {
        Some(_) => Role::Dim,
        None => Role::Bad,
    }
}

fn confidence(key: &LeakedKey, width: u16) -> String {
    let word = match key.sure.as_str() {
        "high" => "very sure",
        "medium" => "sure",
        "low" => "not so sure",
        _ => return fmt::UNKNOWN.into(),
    };
    say::fitting(&[word, &key.sure], width.into())
}
