//! The side menu: the pages in groups with their keys, the settings under a heading, a count beside a page where something needs a look, and the machine at its foot.

mod here;
mod machine;
#[cfg(test)]
mod tests;
use crate::app::App;
use crate::app::mode::{Mode, Over};
use crate::cx::{Cx, Gap};
use crate::pages::Page;
use crate::theme::Role;
use crate::widgets::panel::{self, Head};
use fastgate_status::{Capability, Running, Switch};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

/// An entry of the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    Page(Page),
    Help,
}

/// What goes on now; the numbers over time and what to do about them; what comes next; the
/// settings, under a heading; and the help.
const GROUPS: [(Option<&str>, &[Entry]); 5] = [
    (
        None,
        &[
            Entry::Page(Page::Now),
            Entry::Page(Page::Runs),
            Entry::Page(Page::Errors),
        ],
    ),
    (
        None,
        &[
            Entry::Page(Page::Speed),
            Entry::Page(Page::Disk),
            Entry::Page(Page::Analytics),
            Entry::Page(Page::Improve),
            Entry::Page(Page::Vulnerabilities),
        ],
    ),
    (
        None,
        &[Entry::Page(Page::RemoteCi), Entry::Page(Page::SlopGuard)],
    ),
    (
        Some("Settings"),
        &[
            Entry::Page(Page::InForce),
            Entry::Page(Page::Global),
            Entry::Page(Page::Project),
            Entry::Page(Page::Local),
            Entry::Page(Page::Export),
        ],
    ),
    (None, &[Entry::Help, Entry::Page(Page::Integrations)]),
];

/// What the menu says when the mouse rests on a settings page that needs a project.
const NO_PROJECT: &str = "Open fastgate tui inside a project to use this.";

impl Entry {
    fn name(self) -> &'static str {
        match self {
            Self::Page(page) => page.menu_name(),
            Self::Help => "Help",
        }
    }

    fn key(self) -> String {
        match self {
            Self::Page(page) => page.key().map_or_else(|| "·".into(), String::from),
            Self::Help => "?".into(),
        }
    }
}

/// The entry that is open now.
fn open(app: &App) -> Entry {
    match app.mode {
        Mode::Explaining { .. } => Entry::Help,
        _ => Entry::Page(app.page),
    }
}

/// A line of the menu: an entry, or a group's heading.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Spot {
    Entry(Entry),
    Heading(&'static str),
}

/// Which groups have a blank line above them, and whether the headings fit. A short menu drops
/// gaps first, those around a group with a heading last, because the gap under it is what ends
/// it, then the headings, so every entry and the machine still fit.
fn room(inner: Rect) -> ([bool; GROUPS.len()], bool) {
    let count = |n: usize| u16::try_from(n).unwrap_or(u16::MAX);
    let entries = count(GROUPS.iter().map(|(_, g)| g.len()).sum());
    let heads = count(GROUPS.iter().filter(|(h, _)| h.is_some()).count());
    // Under the entries: a blank line, the machine at its full height, and the folder's lines.
    let foot = 1 + machine::TALL + here::ROWS;
    let spare = inner.height.saturating_sub(entries + foot);
    let headed = spare >= heads;
    let mut left = usize::from(spare.saturating_sub(if headed { heads } else { 0 }));
    let mut gaps = [false; GROUPS.len()];
    let by_head = |n: &usize| GROUPS[*n].0.is_some() || GROUPS[*n - 1].0.is_some();
    let (first, then): (Vec<usize>, Vec<usize>) = (1..GROUPS.len()).partition(by_head);
    for n in first.into_iter().chain(then) {
        if left == 0 {
            break;
        }
        gaps[n] = true;
        left -= 1;
    }
    (gaps, headed)
}

/// Each line with what stands on it, those that fit inside the menu's edges.
fn spots(inner: Rect) -> Vec<(Spot, u16)> {
    let (gaps, heads) = room(inner);
    let mut y = inner.y;
    let mut spots = Vec::new();
    for (n, (head, group)) in GROUPS.iter().enumerate() {
        y += u16::from(gaps[n]);
        let head = head.filter(|_| heads).map(Spot::Heading);
        let lines = head
            .into_iter()
            .chain(group.iter().map(|e| Spot::Entry(*e)));
        for spot in lines {
            if y >= inner.bottom() {
                return spots;
            }
            spots.push((spot, y));
            y += 1;
        }
    }
    spots
}

/// Each entry with the line it stands on, those that fit inside the menu's edges.
fn places(inner: Rect) -> Vec<(Entry, u16)> {
    let entry = |(spot, y)| match spot {
        Spot::Entry(entry) => Some((entry, y)),
        Spot::Heading(_) => None,
    };
    spots(inner).into_iter().filter_map(entry).collect()
}

/// Whether the entry is a page that needs a project the view does not have.
fn needs_project(cx: Option<&Cx<'_>>, entry: Entry) -> bool {
    let Entry::Page(Page::Project | Page::Local) = entry else {
        return false;
    };
    match cx.map(|cx| cx.catalogue) {
        Some(crate::cx::Catalogued::Read(read)) => read.root.is_none(),
        _ => cx.is_none_or(|cx| cx.facts.here.is_none()),
    }
}

/// A section's heading, here and inside a box: written as the entries are, and underlined.
pub(super) fn heading(t: &crate::theme::Theme, words: &'static str) -> Span<'static> {
    let style = t
        .style(Role::Text)
        .add_modifier(ratatui::style::Modifier::UNDERLINED);
    Span::styled(words, style)
}

/// The entry on line `y` of the menu in `area`, as drawn.
pub(crate) fn entry_at(area: Rect, y: u16) -> Option<Entry> {
    let places = places(panel::inner(area));
    places.into_iter().find(|(_, at)| *at == y).map(|(e, _)| e)
}

pub(super) fn draw(app: &App, buf: &mut Buffer, area: Rect, named: bool) {
    let t = &app.theme;
    let inner = panel::draw(t, buf, area, &Head::default());
    let cx = app.cx();
    for (spot, at) in spots(inner) {
        let row = Rect::new(inner.x - 1, at, inner.width + 1, 1);
        match spot {
            Spot::Entry(entry) => line(app, cx.as_ref(), entry, buf, row, named),
            Spot::Heading(head) if named => {
                buf.set_span(inner.x, at, &heading(t, head), inner.width);
            }
            Spot::Heading(_) => {}
        }
    }
    if let Some((foot, lines)) = foot(app, area, named) {
        let lines: Vec<Line<'static>> = lines.into_iter().map(|l| l.line).collect();
        panel::fill(buf, foot, lines);
    }
}

/// The machine at the foot of the menu in `area`, where there is room under the entries.
fn foot(app: &App, area: Rect, named: bool) -> Option<(Rect, Vec<machine::Shown>)> {
    let inner = panel::inner(area);
    let y = spots(inner).last().map_or(inner.y, |(_, y)| y + 1);
    let cx = app.cx().filter(|_| named && y < inner.bottom())?;
    let left = inner.bottom().saturating_sub(y + 1);
    let mut lines = machine::lines(&cx, inner.width, left.saturating_sub(here::ROWS));
    lines.extend(here::lines(app, &cx, inner.width));
    let height = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    let foot = Rect::new(
        inner.x,
        inner.bottom().checked_sub(height)?,
        inner.width,
        height,
    );
    (height <= left).then_some((foot, lines))
}

/// The foot's line under `at`.
fn foot_line(app: &App, area: Rect, named: bool, at: Position) -> Option<machine::Shown> {
    let (foot, lines) = foot(app, area, named)?;
    if !foot.contains(at) {
        return None;
    }
    lines.into_iter().nth(usize::from(at.y - foot.y))
}

/// What the foot's line under `at` says in words, where the mouse rests on one, or why a page
/// under it is grey.
pub(crate) fn hover_at(app: &App, area: Rect, named: bool, at: Position) -> Option<String> {
    let grey = entry_at(area, at.y).filter(|e| needs_project(app.cx().as_ref(), *e));
    match grey {
        Some(_) => Some(NO_PROJECT.to_owned()),
        None => foot_line(app, area, named, at)?.says,
    }
}

/// Whether `at` is on the project switch.
pub(crate) fn switch_at(app: &App, area: Rect, named: bool, at: Position) -> bool {
    foot_line(app, area, named, at).is_some_and(|l| l.switch)
}

/// One entry: the mark and a raised ground when it is open, its name, its count and its key.
fn line(app: &App, cx: Option<&Cx<'_>>, entry: Entry, buf: &mut Buffer, row: Rect, named: bool) {
    let t = &app.theme;
    let is_open = entry == open(app);
    // The open entry has the selection's ground while the menu has the keys, and only its mark
    // while the page has them.
    let keys_here = matches!(
        app.mode,
        Mode::Menu
            | Mode::Explaining {
                over: Over::Menu,
                ..
            }
    );
    if is_open && keys_here {
        buf.set_style(row, t.selected());
    }
    if is_open {
        let mark = if keys_here { Role::Accent } else { Role::Dim };
        buf.set_span(row.x, row.y, &t.span(mark, "▌"), 1);
    }
    let name_style = match (is_open, needs_project(cx, entry)) {
        (true, _) => t.bold(),
        (false, true) => t.style(Role::Dim).add_modifier(Modifier::DIM),
        (false, false) => t.style(Role::Dim),
    };
    let count = cx.and_then(|cx| match entry {
        Entry::Page(page) => count(cx, page),
        _ => None,
    });
    let key = t.span(Role::Dim, entry.key());
    let mut right = Vec::new();
    if let Some((text, role)) = &count {
        right.push(t.span(*role, text.clone()));
        right.push(Span::raw(" "));
    }
    right.push(key);
    let right = Line::from(right);
    let room = row.width.saturating_sub(1);
    let left = match named {
        true => Line::from(Span::styled(entry.name().to_owned(), name_style)),
        false => Line::default(),
    };
    let text = crate::widgets::ends(left, right, room);
    let text = match named {
        true => text,
        // Keys alone: the key first, then the sign.
        false => keys_only(app, entry, count),
    };
    buf.set_line(row.x + 1, row.y, &text, room);
}

fn keys_only(app: &App, entry: Entry, count: Option<(String, Role)>) -> Line<'static> {
    let t = &app.theme;
    let mut spans = vec![Span::styled(
        entry.key(),
        match entry == open(app) {
            true => t.bold(),
            false => t.style(Role::Dim),
        },
    )];
    if let Some((text, role)) = count {
        spans.push(Span::raw(" "));
        spans.push(t.span(role, text));
    }
    Line::from(spans)
}

/// The count beside a page's name, of the project that everything on the page follows. `None`:
/// nothing to say, because it is zero or still being read.
pub(crate) fn count(cx: &Cx<'_>, page: Page) -> Option<(String, Role)> {
    let (sign, count, role) = match page {
        Page::Now => {
            let mine = |r: &&Running| !r.claim && cx.shows(&r.project);
            let count = cx.queue().map(|q| q.running.iter().filter(mine).count());
            ("●", count, Role::Info)
        }
        Page::Errors => ("✗", cx.failing(), Role::Bad),
        Page::Vulnerabilities => ("!", crate::pages::vulnerable(cx), Role::Bad),
        Page::Global => {
            let off = |c: &&Capability| c.state == Switch::Off;
            let count = cx.doc.capabilities.iter().filter(off).count();
            ("!", Ok(count), Role::Warn)
        }
        _ => return None,
    };
    match count {
        Ok(0) | Err(Gap::Reading | Gap::Nothing(_)) => None,
        Ok(n @ ..=9) => Some((format!("{sign}{n}"), role)),
        Ok(_) => Some((format!("{sign}9+"), role)),
        Err(Gap::Unknown(_)) => Some(("?".into(), Role::Dim)),
    }
}
