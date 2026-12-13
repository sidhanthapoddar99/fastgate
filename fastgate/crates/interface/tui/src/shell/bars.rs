//! The rows at the top of every page: the pages, the warning of a late document, the question
//! with the range and the project, and the key numbers.

use crate::app::App;
use crate::cx::{Cx, Gap, Width};
use crate::fmt;
use crate::model::causes;
use crate::model::totals::Range;
use crate::pages::Page;
use crate::shell::{lines_at, put};
use crate::theme::Role;
use crate::widgets::ends;
use fastgate_status::{Capability, Running, Switch};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};

pub(super) fn page_bar(app: &App, buf: &mut Buffer, row: Rect) {
    let t = &app.theme;
    let compact = Width::of(app.size.0) == Width::Compact;
    let mut line = Line::default();
    if !compact {
        line.push_span(Span::raw(" "));
        line.push_span(Span::styled("fastgate", t.bold()));
        line.push_span(Span::raw(" "));
    }
    for page in Page::ALL {
        line.spans.extend(tab(app, page));
    }
    let used = u16::try_from(line.width()).unwrap_or(row.width);
    put(buf, row.x, row.y, row.width, line);
    let left = row.width.saturating_sub(used + 1);
    if let Some(right) = clock(app, compact) {
        // A clock without its last digits would be another time.
        let width = u16::try_from(right.width()).unwrap_or(u16::MAX);
        if width <= left {
            put(buf, row.right() - 1 - width, row.y, width, right);
        }
    }
}

/// One page's name with its count, and a cell of its own on each side.
fn tab(app: &App, page: Page) -> Vec<Span<'static>> {
    let t = &app.theme;
    let open = page == app.page;
    let (left, right) = if open && t.is_plain() {
        ("[", "]")
    } else {
        (" ", " ")
    };
    let pill = |style: Style| if open { t.pill() } else { style };
    let name = format!("{} {}", page.place() + 1, page.title());
    let mut spans = vec![
        Span::styled(left, pill(Style::new())),
        Span::styled(name, pill(t.style(Role::Dim))),
    ];
    let count = app.cx().and_then(|cx| count(&cx, page));
    spans.extend(count.map(|(count, role)| Span::styled(count, pill(t.style(role)))));
    spans.push(Span::styled(right, pill(Style::new())));
    spans
}

/// The count beside a page's name, of the project that everything on the page follows. `None`:
/// nothing to say, because it is zero or still being read.
fn count(cx: &Cx<'_>, page: Page) -> Option<(String, Role)> {
    let (sign, count, role) = match page {
        Page::Now if cx.width == Width::Compact => return None,
        Page::Now => {
            let mine = |r: &&Running| !r.claim && cx.shows(&r.project);
            let count = cx.queue().map(|q| q.running.iter().filter(mine).count());
            ("●", count, Role::Accent)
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
        Ok(n @ ..=9) => Some((format!(" {sign}{n}"), role)),
        Ok(_) => Some((format!(" {sign}9+"), role)),
        Err(Gap::Unknown(_)) => Some((" ?".into(), Role::Dim)),
    }
}

/// The machine's name and its clock. Without its local time there is no clock, because another
/// zone's time would mislead.
fn clock(app: &App, compact: bool) -> Option<Line<'static>> {
    let t = &app.theme;
    let cx = app.cx()?;
    let ms = i64::try_from(cx.now_ms).ok()?;
    let clock = cx.facts.time.seconds(ms);
    let host = cx.doc.host.clone().filter(|_| !compact);
    let text = match (host, clock) {
        (Some(host), Some(clock)) => {
            let room = 28 - fmt::cells(&clock) - 3;
            format!("{} · {clock}", fmt::fit(&host, room))
        }
        (Some(one), None) | (None, Some(one)) => one,
        (None, None) => return None,
    };
    Some(Line::from(t.span(Role::Dim, text)))
}

/// Says that the numbers are old, in the row that is empty otherwise.
pub(super) fn late(app: &App, buf: &mut Buffer, row: Rect) {
    let (Some(old), Some(cx)) = (app.late_for(), app.cx()) else {
        return;
    };
    let t = &app.theme;
    let mut text = format!(
        "! These numbers are {} old. fastgate has not answered",
        fmt::took(old / 1000 * 1000)
    );
    let came = i64::try_from(cx.doc.at_ms).ok();
    if let Some(clock) = came.and_then(|ms| cx.facts.time.seconds(ms)) {
        text.push_str(&format!(" since {clock}"));
    }
    text.push('.');
    let style = t.style(Role::Warn).add_modifier(Modifier::BOLD);
    lines_at(buf, row, 1, [Line::from(Span::styled(text, style))]);
}

pub(super) fn question(app: &App, buf: &mut Buffer, row: Rect) {
    let t = &app.theme;
    let left = Line::from(Span::styled(app.page.question(), t.bold()));
    let right = app.cx().map_or_else(Line::default, |cx| scope(app, &cx));
    lines_at(buf, row, 1, [ends(left, right, row.width - 2)]);
}

/// The range and the project that the page follows, or the folder on Setup.
fn scope(app: &App, cx: &Cx<'_>) -> Line<'static> {
    let t = &app.theme;
    if app.page == Page::Setup {
        let folder = cx.facts.names.path(&cx.doc.folder.to_string_lossy());
        return Line::from(t.span(Role::Dim, fmt::fit(&folder, 60)));
    }
    let mut line = Line::default();
    if let Some((head, _)) = app.sorted().filter(|(head, _)| !has_head(app, head)) {
        line.push_span(t.span(Role::Dim, format!("sorted by {} · ", head.to_lowercase())));
    }
    line.push_span(match (app.page, stale(cx)) {
        (Page::Now, Some(old)) => t.span(Role::Warn, format!("read {} ago", fmt::took(old))),
        (Page::Now, None) => t.span(Role::Dim, "Right now"),
        (Page::Improve, _) => t.span(Role::Dim, since(cx, Range::Week)),
        _ => t.span(Role::Dim, since(cx, cx.scope.range)),
    });
    line.push_span(t.span(Role::Dim, " · "));
    line.push_span(match &cx.scope.project {
        None => t.span(Role::Dim, "all projects"),
        // A filter that is on must stand out, because it hides rows.
        Some(id) => Span::styled(
            format!("only {}", cx.facts.names.project(id)),
            t.style(Role::Accent).add_modifier(Modifier::BOLD),
        ),
    });
    line
}

/// Whether the table shows this head, with its mark.
fn has_head(app: &App, head: &str) -> bool {
    app.shown.as_ref().is_some_and(|shown| {
        let mut headed = shown.sections.iter().filter(|s| s.head);
        !shown.rows.is_empty() && headed.any(|s| s.columns.iter().any(|c| c.name == head))
    })
}

/// The range by name, or `since 12 Dec` when fastgate began to count inside it. When that is
/// today, its hour: `since 14:11`.
fn since(cx: &Cx<'_>, range: Range) -> String {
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
        .map_or_else(|| range.name().to_owned(), |date| format!("since {date}"))
}

/// How old the queue's reading is, when it is older than it should be.
fn stale(cx: &Cx<'_>) -> Option<u64> {
    let queue = cx.queue().ok()?;
    let old = cx.now_ms.saturating_sub(queue.clock.read_at_ms) / 1000 * 1000;
    (old > 2_000 && old > 2 * queue.clock.every_ms).then_some(old)
}

/// The key numbers, each a label, a value and what to hold it against.
pub(super) fn tiles(app: &App, cx: &Cx<'_>, buf: &mut Buffer, area: Rect) {
    let Some(shown) = &app.shown else {
        return;
    };
    let t = cx.theme;
    let mut x = area.x + 1;
    for tile in shown.model.tiles(cx) {
        let left = (area.right() - 1).saturating_sub(x);
        let width = tile.width.saturating_sub(2).min(left);
        let label = Line::from(t.span(Role::Dim, tile.label.to_uppercase()));
        let mut value = tile.value;
        value.style = t.bold().patch(value.style);
        let mut context = tile.context;
        context.style = t.style(Role::Dim).patch(context.style);
        for (y, line) in (area.y..area.bottom()).zip([label, value, context]) {
            put(buf, x, y, width, line);
        }
        x = x.saturating_add(tile.width);
    }
}
