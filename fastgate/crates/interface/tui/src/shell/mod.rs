//! Draws one frame from the app's state. It changes nothing and works nothing out: what is
//! listed was settled when the state changed.

pub(crate) mod bars;
mod foot;
pub(crate) mod help;
pub(crate) mod layout;
pub(crate) mod menu;
pub(crate) mod opened;
pub(crate) mod over;
pub(crate) mod table;

use crate::app::mode::Mode;
use crate::app::{App, Shown};
use crate::cx::Cx;
use crate::pages::{Detail, Room};
use crate::theme::{Role, Theme};
use crate::widgets;
use crate::widgets::panel::{self, Head};
use layout::{Body, Frame, INDENT, inner_room};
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
    bars::head(app, buf, frame.head);
    bars::late(app, buf, frame.late);
    menu::draw(app, buf, frame.menu, frame.named());
    let title = app.page.title();
    match (&app.mode, app.mode.opened(), app.cx()) {
        (Mode::Explaining { top, .. }, _, Some(_)) => {
            bars::title(app, buf, frame.title, "Help");
            help::draw(app, buf, frame.unfiltered(), *top);
        }
        (_, Some(run), Some(cx)) => opened::draw(&cx, run, buf, &frame),
        (Mode::Picking(picker), _, Some(_)) => {
            bars::title(app, buf, frame.title, title);
            let head = Head::new("Projects").focused(true);
            bars::filter::draw(app, buf, frame.filter);
            let inner = panel::draw(t, buf, frame.page, &head);
            over::picker::draw(t, picker, buf, inner);
        }
        (_, _, Some(cx)) => {
            bars::title(app, buf, frame.title, title);
            bars::filter::draw(app, buf, frame.filter);
            body(app, &cx, buf);
        }
        (_, _, None) => {
            bars::title(app, buf, frame.title, title);
            reading(app, buf, frame.page);
        }
    }
    if let Some(cx) = app.cx()
        && let Some((over, popup, theme)) = over::setting::popup(app, &cx)
    {
        widgets::popup::draw(&theme, buf, over, &popup);
    }
    foot::keys(app, buf, frame.keys);
    foot::notice(app, buf, frame.notice);
}

fn body(app: &App, cx: &Cx<'_>, buf: &mut Buffer) {
    let (Some(body), Some(shown)) = (Body::of(app), &app.shown) else {
        return;
    };
    let Some(sheet) = &body.sheet else {
        return parts(app, cx, shown, &body, buf);
    };
    // The parts in view are drawn whole on a sheet of their own, and the window shows its lines.
    let mut whole = Buffer::empty(body.drawn());
    whole.set_style(whole.area, cx.theme.base());
    parts(app, cx, shown, &body, &mut whole);
    for at in sheet.window.positions() {
        let from = (at.x, at.y + sheet.top);
        if whole.area.contains(from.into()) {
            buf[at] = whole[from].clone();
        }
    }
    for at in sheet.thumb().into_iter().flat_map(Rect::positions) {
        buf.set_span(at.x, at.y, &cx.theme.span(Role::Dim, "▐"), 1);
    }
}

fn parts(app: &App, cx: &Cx<'_>, shown: &Shown, body: &Body, buf: &mut Buffer) {
    if body.tiles.height > 0 && body.in_view(body.tiles) {
        bars::tiles(cx, shown.model.tiles(cx), buf, body.tiles);
    }
    if body.graph.height > 0
        && let Some(graph) = shown
            .model
            .graph(cx, inner_room(body.graph), app.selected())
    {
        boxed(cx.theme, buf, body.graph, graph);
    }
    table::draw(app, cx, body, buf);
    if let Some(at) = app.selected().filter(|_| body.detail.height > 0) {
        let make = |room| shown.model.detail(cx, at, room);
        spilled(cx.theme, buf, body.detail, make);
    }
    if body.below.height > 0
        && let Some(below) = shown.model.below(cx, inner_room(body.below))
    {
        boxed(cx.theme, buf, body.below, below);
    }
}

/// A detail in its box: the title on the edge, what it says at the right, and its lines.
pub(crate) fn boxed(t: &Theme, buf: &mut Buffer, area: Rect, detail: Detail) {
    let head = Head {
        title: detail.title,
        note: detail.right,
        focused: false,
    };
    let inner = panel::draw(t, buf, area, &head);
    panel::fill(buf, inner, detail.lines);
}

/// A detail whose head may be longer than the top edge of its box. Then the head stands inside,
/// as the box's first lines, and the page is asked again for the rows that are left, so that no
/// word of it is cut. The edge keeps a word that says what the box is.
pub(crate) fn spilled(t: &Theme, buf: &mut Buffer, area: Rect, make: impl Fn(Room) -> Detail) {
    let room = inner_room(area);
    let detail = make(room);
    let head = Head {
        title: detail.title.clone(),
        note: detail.right.clone(),
        focused: false,
    };
    let (title_fits, note_fits) = panel::on_edge(&head, area.width);
    if note_fits {
        return boxed(t, buf, area, detail);
    }
    let mut inside = Vec::new();
    if !title_fits {
        let words = crate::widgets::plain(&detail.title.spans);
        let lines = crate::widgets::wrapped(t, Role::Text, &words, room.width);
        inside.extend(lines.into_iter().map(|line| line.patch_style(t.bold())));
    }
    // A note that fits its line keeps its own colours, such as a project's dot.
    match detail.right.width() {
        0 => {}
        width if width <= usize::from(room.width) => inside.push(detail.right.clone()),
        _ => {
            let note = crate::widgets::plain(&detail.right.spans);
            inside.extend(crate::widgets::wrapped(t, Role::Dim, &note, room.width));
        }
    }
    let left = room
        .rows
        .saturating_sub(u16::try_from(inside.len()).unwrap_or(u16::MAX));
    let detail = make(Room { rows: left, ..room });
    let title = match title_fits {
        true => detail.title,
        false => Line::raw("Selected"),
    };
    let head = Head {
        title,
        note: Line::default(),
        focused: false,
    };
    let inner = panel::draw(t, buf, area, &head);
    inside.extend(detail.lines);
    panel::fill(buf, inner, inside);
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
