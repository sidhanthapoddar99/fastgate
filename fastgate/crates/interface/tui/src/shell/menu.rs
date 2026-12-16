//! The side menu: the pages in three groups with their keys, a count beside a page where something
//! needs a look, and the machine at its foot.

mod here;
mod machine;
use crate::app::App;
use crate::app::mode::Mode;
use crate::cx::{Cx, Gap};
use crate::model::causes;
use crate::pages::Page;
use crate::theme::Role;
use crate::widgets::panel::{self, Head};
use fastgate_status::{Capability, Running, Switch};
use ratatui::buffer::Buffer;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};

/// An entry of the menu.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entry {
    Page(Page),
    Help,
}

/// What goes on now; the numbers over time and what to do about them; what comes next; and the
/// settings with the help.
const GROUPS: [&[Entry]; 4] = [
    &[
        Entry::Page(Page::Now),
        Entry::Page(Page::Runs),
        Entry::Page(Page::Errors),
    ],
    &[
        Entry::Page(Page::Speed),
        Entry::Page(Page::Disk),
        Entry::Page(Page::Analytics),
        Entry::Page(Page::Improve),
    ],
    &[Entry::Page(Page::RemoteCi), Entry::Page(Page::SlopGuard)],
    &[
        Entry::Page(Page::Setup),
        Entry::Page(Page::SetupProject),
        Entry::Page(Page::SetupLocal),
        Entry::Page(Page::Settings),
        Entry::Help,
    ],
];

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

/// Each entry with the line it stands on, those that fit inside the menu's edges.
fn places(inner: Rect) -> Vec<(Entry, u16)> {
    let entries: usize = GROUPS.iter().map(|g| g.len()).sum();
    let gaps = u16::from(inner.height >= entries as u16 + 2 + machine::TALL);
    let mut y = inner.y;
    let mut places = Vec::new();
    for (n, group) in GROUPS.iter().enumerate() {
        if n > 0 {
            y += gaps;
        }
        for entry in *group {
            if y >= inner.bottom() {
                return places;
            }
            places.push((*entry, y));
            y += 1;
        }
    }
    places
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
    for (entry, at) in places(inner) {
        let row = Rect::new(inner.x - 1, at, inner.width + 1, 1);
        line(app, cx.as_ref(), entry, buf, row, named);
    }
    if let Some((foot, lines)) = foot(app, area, named) {
        let lines: Vec<Line<'static>> = lines.into_iter().map(|l| l.line).collect();
        panel::fill(buf, foot, lines);
    }
}

/// The machine at the foot of the menu in `area`, where there is room under the entries.
fn foot(app: &App, area: Rect, named: bool) -> Option<(Rect, Vec<machine::Shown>)> {
    let inner = panel::inner(area);
    let y = places(inner).last().map_or(inner.y, |(_, y)| y + 1);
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

/// What the foot's line under `at` says in words, where the mouse rests on one.
pub(crate) fn hover_at(app: &App, area: Rect, named: bool, at: Position) -> Option<String> {
    foot_line(app, area, named, at)?.says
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
    let keys_here = matches!(app.mode, Mode::Menu | Mode::Explaining { menu: true, .. });
    if is_open && keys_here {
        buf.set_style(row, t.selected());
    }
    if is_open {
        let mark = if keys_here { Role::Accent } else { Role::Dim };
        buf.set_span(row.x, row.y, &t.span(mark, "▌"), 1);
    }
    let name_style = match is_open {
        true => t.bold(),
        false => t.style(Role::Dim),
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
        Page::Errors => {
            let mine = cx.commands().map(|c| {
                let mine = c.causes.iter().filter(|cause| cx.shows(&cause.project));
                causes::failing(&causes::cause_rows(mine))
            });
            ("✗", mine, Role::Bad)
        }
        Page::Setup => {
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
