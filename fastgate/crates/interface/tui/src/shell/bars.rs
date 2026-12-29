//! The rows at the top: the head with the name, how old the numbers are and the clock, the
//! warning of a late document, the page's title with the range and the project, and the key
//! numbers in their boxes.

use crate::app::App;
use crate::cx::Cx;
use crate::fmt;
use crate::model::scope::Depth;
use crate::model::totals::Range;
use crate::pages::{Page, Tile};
use crate::shell::{lines_at, put};
use crate::theme::Role;
use crate::widgets::panel::{self, Head, SIDES};
use crate::widgets::{APART, ends};

pub(crate) mod filter;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};

/// `◆ fastgate 0.4.2` at the left, and `0.4.3 is out` when a newer one is known; how old the numbers are, the machine and the clock at the right.
pub(super) fn head(app: &App, buf: &mut Buffer, row: Rect) {
    let t = &app.theme;
    let mut left = Line::from(vec![
        t.span(Role::Accent, "◆ "),
        Span::styled("fastgate", t.bold()),
    ]);
    if let Some(cx) = app.cx() {
        left.push_span(t.span(Role::Dim, format!("  {}", cx.doc.fastgate)));
    }
    let inner = Rect::new(row.x + 2, row.y, row.width.saturating_sub(4), 1);
    let right = |host| app.cx().map(|cx| clock(app, &cx, host)).unwrap_or_default();
    let mut whole = right(true);
    if let Some(newer) = app.upgrade.newer() {
        let news = t.span(Role::Text, format!(" · {newer} is out"));
        // Where the row is too short for all, the machine's name gives way to the news.
        let fits = |right: &Line<'_>| {
            left.width() + news.width() + APART + right.width() <= usize::from(inner.width)
        };
        let found = [whole.clone(), right(false)].into_iter().find(fits);
        if let Some(beside) = found {
            left.push_span(news);
            whole = beside;
        }
    }
    put(
        buf,
        inner.x,
        inner.y,
        inner.width,
        ends(left, whole, inner.width),
    );
}

/// `read just now · dev-desktop · Sat 12 Dec  14:32:07`. Without its local time there is no
/// clock, because another zone's time would mislead.
fn clock(app: &App, cx: &Cx<'_>, host: bool) -> Line<'static> {
    let t = &app.theme;
    let mut spans = Vec::new();
    let old = cx.now_ms.saturating_sub(cx.doc.at_ms) / 1000 * 1000;
    let read = match old {
        0..2_000 => "read just now".to_owned(),
        _ => format!("read {} ago", fmt::took(old)),
    };
    spans.push(t.span(
        if app.late_for().is_some() {
            Role::Warn
        } else {
            Role::Dim
        },
        read,
    ));
    if let Some(host) = cx.doc.host.as_ref().filter(|_| host) {
        spans.push(t.span(Role::Dim, format!("  ·  {}", fmt::fit(host, 24))));
    }
    let ms = i64::try_from(cx.now_ms).ok();
    let time = &cx.facts.time;
    if let Some(clock) = ms.and_then(|ms| time.seconds(ms)) {
        let day = ms.and_then(|ms| {
            let name = time.weekday(time.age(ms)?)?;
            Some(format!("{name} {}  ", time.date(ms)?))
        });
        spans.push(Span::raw("     "));
        spans.push(Span::styled(
            format!("{}{clock}", day.unwrap_or_default()),
            t.style(Role::Text),
        ));
    }
    Line::from(spans)
}

/// Says that the numbers are old, in the row under the title that is empty otherwise: whole
/// where it fits, else without the time it came. While they are not, another fastgate in this
/// one's place says there what comes, until the view restarts.
pub(super) fn late(app: &App, buf: &mut Buffer, row: Rect) {
    let (Some(old), Some(cx)) = (app.late_for(), app.cx()) else {
        let waiting = app.upgrade.waiting();
        if !waiting.is_empty() {
            // The one filled row of the page, so a view that is open for days is not overlooked.
            let said = crate::say::fitting(&waiting, usize::from(row.width.saturating_sub(4)));
            let said = Span::styled(format!(" {said} "), app.theme.tab(true));
            lines_at(buf, row, 1, [Line::from(said)]);
        }
        return;
    };
    let t = &app.theme;
    let old = format!("! These numbers are {} old", fmt::took(old / 1000 * 1000));
    let came = i64::try_from(cx.doc.at_ms).ok();
    let since = came.and_then(|ms| cx.facts.time.seconds(ms));
    let whole = match since {
        Some(clock) => format!("{old}. fastgate has not answered since {clock}."),
        None => format!("{old}. fastgate has not answered."),
    };
    let room = usize::from(row.width.saturating_sub(2));
    let text = crate::say::fitting(&[whole, format!("{old}.")], room);
    let style = t.style(Role::Warn).add_modifier(Modifier::BOLD);
    lines_at(buf, row, 1, [Line::from(Span::styled(text, style))]);
}

/// The page's name, with the project it is in, its question dim beside it, and what the page
/// counts at the right.
pub(super) fn title(app: &App, buf: &mut Buffer, row: Rect, name: &str) {
    let t = &app.theme;
    let right = app.cx().map_or_else(Line::default, |cx| scope(app, &cx));
    let inner = Rect::new(row.x + 1, row.y, row.width.saturating_sub(2), 1);
    let mut left = Line::from(Span::styled(name.to_owned(), t.bold()));
    match app.page {
        page if page.has_tabs() && app.scope.opened() => {
            left = Line::from(tabs(app, row.width));
        }
        page => {
            if let Some(project) = in_project(app) {
                left.push_span(t.span(Role::Dim, " › "));
                left.push_span(Span::styled(project, t.bold()));
            }
            let taken = left.width() + 3 + right.width() + 2;
            let room = usize::from(inner.width).saturating_sub(taken);
            let asks = question(page, room);
            left.push_span(t.span(Role::Dim, format!("   {asks}")));
        }
    }
    put(
        buf,
        inner.x,
        inner.y,
        inner.width,
        ends(left, right, inner.width),
    );
}

/// The page's question, or its first half where the whole one has no room.
fn question(page: Page, room: usize) -> String {
    let whole = page.question();
    match whole.split_once(", ") {
        Some((first, _)) if fmt::cells(whole) > room => format!("{first}?"),
        _ => whole.to_owned(),
    }
}

/// The name of what is open: a project, all of them, or an export.
fn in_project(app: &App) -> Option<String> {
    if let Some(export) = app
        .scope
        .study
        .export
        .as_ref()
        .filter(|_| app.page == Page::Analytics)
    {
        return Some(crate::app::trail::export_name(&export.path));
    }
    match &app.scope.depth {
        Depth::Projects => None,
        Depth::One(id) => Some(app.cx()?.facts.names.project(id)),
        Depth::All => Some(crate::pages::projects::ALL.to_owned()),
    }
}

/// What is open and the tabs of the page as chips, where a click picks one.
fn tabs(app: &App, width: u16) -> Vec<Span<'static>> {
    filter::tab_pieces(app, width)
        .into_iter()
        .map(|(text, style, _)| Span::styled(text, style))
        .collect()
}

/// What the title says at its right: a sort the list has no room to show, how old Now's numbers
/// are, what a list of projects counts, since when fastgate counts inside the chosen days, or the
/// folder on Setup. The days chosen in a project are on the filter line under it.
fn scope(app: &App, cx: &Cx<'_>) -> Line<'static> {
    let t = &app.theme;
    if app.page.is_setup() {
        let folder = cx.facts.names.path(&cx.doc.folder.to_string_lossy());
        // The project's pages name the project they set up.
        let project = match (app.page, &cx.facts.here) {
            (Page::Project | Page::Local, Some(id)) => {
                format!("{} · ", cx.facts.names.project(id))
            }
            _ => String::new(),
        };
        return Line::from(t.span(Role::Dim, fmt::fit(&format!("{project}{folder}"), 60)));
    }
    let mut line = Line::default();
    // A sort by a column the list has no room for is said here, with the same sign as a head.
    if let Some((head, largest)) = app.sorted().filter(|(head, _)| !has_head(app, head)) {
        let sign = if largest { "▾" } else { "▴" };
        line.push_span(t.span(
            Role::Dim,
            format!("sorted by {}{sign}", head.to_lowercase()),
        ));
    }
    let asked = crate::pages::asks(app.page, cx).map(|ask| cx.analyses.find(&ask));
    let newer = asked.is_some_and(|found| found.reading && found.read.is_some());
    let said = match (app.page, stale(cx)) {
        _ if newer => Some(t.span(Role::Dim, "reading newer runs…")),
        (Page::Now, Some(old)) => Some(t.span(Role::Warn, format!("read {} ago", fmt::took(old)))),
        // These have no days: they say what is so now, or ran last.
        (Page::Now | Page::Recent | Page::Vulnerabilities, _) => None,
        _ if cx.lists_projects() => Some(t.span(Role::Dim, week(app, cx))),
        (Page::Activity | Page::Analytics, _) => None,
        (page, _) if page.is_soon() => Some(t.span(Role::Dim, "coming soon")),
        (Page::Improve, _) => since(cx, Range::Week).map(|s| t.span(Role::Dim, s)),
        _ => since(cx, cx.range()).map(|s| t.span(Role::Dim, s)),
    };
    if let Some(said) = said {
        if !line.spans.is_empty() {
            line.push_span(t.span(Role::Dim, " · "));
        }
        line.push_span(said);
    }
    line
}

/// What a list of projects counts, which is the same on every page: 7 days, and which runs.
fn week(app: &App, cx: &Cx<'_>) -> String {
    let mut said = vec!["last 7 days".to_owned()];
    let counts = filter::counts_runs(app.page);
    if let Some(left) = filter::left_out(app).filter(|_| counts) {
        said.push(match app.scope.narrowed {
            true => "all runs".to_owned(),
            false => format!("full runs, {left} left out"),
        });
    }
    said.extend(since(cx, Range::Week));
    said.join(" · ")
}

/// Whether the list shows this head, with its mark.
fn has_head(app: &App, head: &str) -> bool {
    app.shown.as_ref().is_some_and(|shown| {
        let mut headed = shown.sections.iter().filter(|s| s.head);
        !shown.rows.is_empty() && headed.any(|s| s.columns.iter().any(|c| c.name == head))
    })
}

/// `counting since 12 Dec` when fastgate began to count inside the range, and `None` when it
/// counts all of it. When that is today, its hour: `counting since 14:11`.
fn since(cx: &Cx<'_>, range: Range) -> Option<String> {
    let oldest = cx.commands().ok().and_then(|c| c.oldest_ms);
    let time = &cx.facts.time;
    let began = oldest.filter(|ms| {
        let days = range.window().to;
        time.age(*ms).is_some_and(|age| age == 0 || age < days)
    });
    let told = |ms| match time.age(ms) {
        Some(0) => time.clock(ms),
        _ => time.date(ms),
    };
    began
        .and_then(told)
        .map(|date| format!("counting since {date}"))
}

/// How old the queue's reading is, when it is older than it should be.
fn stale(cx: &Cx<'_>) -> Option<u64> {
    let queue = cx.queue().ok()?;
    let old = cx.now_ms.saturating_sub(queue.clock.read_at_ms) / 1000 * 1000;
    (old > 2_000 && old > 2 * queue.clock.every_ms).then_some(old)
}

/// The key numbers, each in a small box of the same width: the label on its edge, the value,
/// and what to hold it against.
pub(super) fn tiles(cx: &Cx<'_>, tiles: Vec<Tile>, buf: &mut Buffer, area: Rect) {
    let t = cx.theme;
    let widths = tile_widths(&tiles, area.width);
    let mut x = area.x;
    for (tile, width) in tiles.into_iter().zip(widths) {
        let rect = Rect::new(x, area.y, width, area.height);
        let inner = panel::draw(t, buf, rect, &Head::new(tile.label.clone()));
        let mut value = tile.value;
        value.style = t.bold().patch(value.style);
        let mut context = tile.context;
        context.style = t.style(Role::Dim).patch(context.style);
        panel::fill(buf, inner, [value, context]);
        x = x.saturating_add(width + 1);
    }
}

/// The width of each box of key numbers, a gap between two. Each gets what its words need and
/// the rest is shared out evenly; without room for that, every box is as wide as the others,
/// which is the room the page fitted its words to.
pub(crate) fn tile_widths(tiles: &[Tile], width: u16) -> Vec<u16> {
    let count = u16::try_from(tiles.len()).unwrap_or(1).max(1);
    let room = width.saturating_sub(count - 1);
    let need: Vec<u16> = tiles
        .iter()
        .map(|tile| {
            // The title stands two cells in with a space after it, as the words inside do.
            let words = [
                fmt::cells(&tile.label) + 1,
                tile.value.width(),
                tile.context.width(),
            ];
            let most = words.into_iter().max().unwrap_or(0);
            u16::try_from(most)
                .unwrap_or(u16::MAX)
                .saturating_add(SIDES)
        })
        .collect();
    let needed: u16 = need.iter().fold(0, |a, n| a.saturating_add(*n));
    let mut widths: Vec<u16> = match needed <= room {
        true => {
            let spare = (room - needed) / count;
            need.iter().map(|n| n + spare).collect()
        }
        false => short(&need, tiles, room),
    };
    // What rounding leaves goes to the last, so the row ends at the page's edge.
    let used: u16 = widths.iter().sum();
    if let Some(last) = widths.last_mut() {
        *last += room.saturating_sub(used);
    }
    widths
}

/// Tiles that do not all fit: each first gets the words inside it whole, because a cut number
/// says something wrong, then the rest of the row goes to the titles that are cut most. Where even
/// the words do not fit, an even share, which is the room each page fits its words to.
fn short(need: &[u16], tiles: &[Tile], room: u16) -> Vec<u16> {
    let count = u16::try_from(tiles.len()).unwrap_or(1).max(1);
    let words: Vec<u16> = tiles
        .iter()
        .map(|tile| {
            let most = tile.value.width().max(tile.context.width());
            u16::try_from(most)
                .unwrap_or(u16::MAX)
                .saturating_add(SIDES)
        })
        .collect();
    let least: u16 = words.iter().fold(0, |a, n| a.saturating_add(*n));
    if least > room {
        return vec![room / count; tiles.len()];
    }
    let mut widths = words;
    let mut left = room - least;
    // A cell at a time to the tile that is shortest of what it needs, so none is cut more than
    // it must be.
    while left > 0 {
        let wanting = (0..widths.len())
            .filter(|i| widths[*i] < need[*i])
            .max_by_key(|i| need[*i] - widths[*i]);
        let Some(at) = wanting else { break };
        widths[at] += 1;
        left -= 1;
    }
    widths
}
