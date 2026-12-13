//! Draws one frame from the app's state. It changes nothing and works nothing out: what is
//! listed was settled when the state changed.

mod bars;
mod foot;
pub(crate) mod help;
pub(crate) mod layout;
mod picker;
pub(crate) mod table;

use crate::app::App;
use crate::app::mode::Mode;
use crate::cx::Cx;
use crate::pages::opened;
use crate::theme::{Role, Theme};
use crate::widgets;
use layout::{Body, Frame, INDENT};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::text::Line;

/// The first read of a machine is quick. After this long it is worth a word.
const SLOW_MS: u64 = 3_000;

pub(crate) fn draw(app: &App, buf: &mut Buffer) {
    let known = Rect::new(0, 0, app.size.0, app.size.1);
    if buf.area == known {
        return frame(app, buf);
    }
    // The window changed and the message that says so has not come yet. Everything is laid out
    // for the size the app knows, so this one frame shows the part that both have.
    let mut whole = Buffer::empty(known);
    frame(app, &mut whole);
    buf.set_style(buf.area, app.theme.base());
    for at in buf.area.intersection(known).positions() {
        buf[at] = whole[at].clone();
    }
}

fn frame(app: &App, buf: &mut Buffer) {
    let area = buf.area;
    let t = &app.theme;
    buf.set_style(area, t.base());
    if !layout::fits(app.size) {
        too_small(t, buf);
        return;
    }
    let frame = Frame::of(app.size);
    bars::page_bar(app, buf, frame.bar);
    bars::late(app, buf, frame.late);
    match (&app.mode, app.mode.opened(), app.cx()) {
        (Mode::Explaining { top, .. }, _, Some(_)) => {
            bars::question(app, buf, frame.question);
            let lines = help::lines(app).into_iter().skip(*top);
            lines_at(buf, frame.page, 0, lines);
        }
        (_, Some(run), Some(cx)) => {
            let room = layout::opened_room(app.size);
            lines_at(buf, frame.opened, 0, opened::lines(&cx, run, room));
        }
        (Mode::Picking(picker), _, Some(_)) => {
            bars::question(app, buf, frame.question);
            picker::draw(t, picker, buf, frame.page);
        }
        (_, _, Some(cx)) => {
            bars::question(app, buf, frame.question);
            bars::tiles(app, &cx, buf, frame.tiles);
            body(app, &cx, buf);
        }
        (_, _, None) => {
            bars::question(app, buf, frame.question);
            reading(app, buf, frame.page);
        }
    }
    foot::keys(app, buf, frame.keys);
    foot::notice(app, buf, frame.notice);
}

fn body(app: &App, cx: &Cx<'_>, buf: &mut Buffer) {
    let (Some(body), Some(shown)) = (Body::of(app), &app.shown) else {
        return;
    };
    if body.intro.height > 0
        && let Some(intro) = shown.model.intro(cx)
    {
        lines_at(buf, body.intro, INDENT, [intro]);
    }
    table::draw(app, cx, &body, buf);
    if let Some(at) = app.selected().filter(|_| body.detail.height > 0) {
        detail(app, cx, &body, at, buf);
    }
    let room = crate::pages::Room {
        width: body.below.width.saturating_sub(INDENT + 1),
        rows: body.below.height,
    };
    if room.rows > 0 {
        lines_at(buf, body.below, INDENT, shown.model.below(cx, room));
    }
}

/// `▌`, the title and what it says at the right edge, and the lines under it.
fn detail(app: &App, cx: &Cx<'_>, body: &Body, at: usize, buf: &mut Buffer) {
    let Some(shown) = &app.shown else {
        return;
    };
    let (area, room) = (body.detail, body.detail_room());
    let indent = area.width - room.width - u16::from(area.x == 0);
    let detail = shown.model.detail(cx, at, room);
    let mark = cx.theme.span(Role::Accent, "▌");
    buf.set_span(area.x + indent - 2, area.y, &mark, 1);
    let mut title = detail.title;
    title.style = cx.theme.bold().patch(title.style);
    let title = widgets::ends(title, detail.right, room.width);
    put(buf, area.x + indent, area.y, room.width, title);
    let lines = detail.lines.into_iter().take(usize::from(room.rows));
    for (y, line) in (area.y + 1..area.bottom()).zip(lines) {
        put(buf, area.x + indent, y, room.width, line);
    }
}

/// Lines from the top of the area, one column free at its right edge when they are moved in.
fn lines_at(
    buf: &mut Buffer,
    area: Rect,
    indent: u16,
    lines: impl IntoIterator<Item = Line<'static>>,
) {
    let width = area.width.saturating_sub(indent + u16::from(indent > 0));
    for (y, line) in (area.y..area.bottom()).zip(lines) {
        put(buf, area.x + indent, y, width, line);
    }
}

/// One line, cut with `…` when it is too long, so nothing is lost without a mark.
pub(crate) fn put(buf: &mut Buffer, x: u16, y: u16, width: u16, line: Line<'static>) {
    buf.set_line(x, y, &widgets::cut(line, width), width);
}

fn reading(app: &App, buf: &mut Buffer, area: Rect) {
    let waited = app.clock.steady_ms;
    let text = if waited < SLOW_MS {
        "Reading…".to_owned()
    } else {
        format!(
            "Still reading after {}s. The first look at the machine is slow.",
            waited / 1000
        )
    };
    let line = Line::from(app.theme.span(Role::Dim, text));
    lines_at(buf, area, INDENT, [line]);
}

/// Some windows are too small for this sentence too, so it takes as many rows as it needs.
fn too_small(t: &Theme, buf: &mut Buffer) {
    let area = buf.area;
    let (width, height) = layout::LEAST;
    let text = format!(
        "Make this window at least {width} by {height}. It is {} by {}. q quits.",
        area.width, area.height
    );
    let lines = widgets::wrapped(t, Role::Text, &text, area.width);
    lines_at(buf, area, 0, lines);
}
