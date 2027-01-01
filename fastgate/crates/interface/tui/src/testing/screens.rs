//! Screens as committed text, and the rules that every screen keeps at every size.

use super::Stage;
use crate::pages::{Detail, Room};
use crate::theme::{Scheme, Theme};
use fastgate_status::{Part, Status};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use std::path::PathBuf;

/// The sizes that every page is drawn at.
const SIZES: [(u16, u16); 7] = [
    (80, 20),
    (80, 24),
    (100, 30),
    (115, 60),
    (120, 40),
    (160, 48),
    (200, 60),
];

/// Compares with `tests/screens/<file>.txt`, or writes it when FASTGATE_WRITE_SCREENS is set.
/// Read the difference before committing it.
pub(crate) fn committed(file: &str, screens: &[(String, String)]) {
    let now: String = screens
        .iter()
        .map(|(name, text)| format!("=== {name} ===\n{text}"))
        .collect();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/screens")
        .join(format!("{file}.txt"));
    if std::env::var_os("FASTGATE_WRITE_SCREENS").is_some() {
        std::fs::write(&path, &now).expect("writing the screens");
        return;
    }
    let committed = std::fs::read_to_string(&path).unwrap_or_default();
    if committed == now {
        return;
    }
    let pairs = committed.lines().zip(now.lines());
    let same = pairs.take_while(|(a, b)| a == b).count();
    let was = committed.lines().nth(same).unwrap_or("(nothing)");
    let is = now.lines().nth(same).unwrap_or("(nothing)");
    panic!(
        "{} differs at line {}:\n was {was}\n  is {is}\nFASTGATE_WRITE_SCREENS=1 writes it again",
        path.display(),
        same + 1
    );
}

/// [`fits_in`] the three ways a page is drawn: in colours of its own, in the terminal's own and
/// without any. Which colours they are changes no page but Setup, which names the theme.
pub(crate) fn fits(doc: &Status, keys: &str) {
    for theme in [
        Theme::exact(Scheme::Violet),
        Theme::exact(Scheme::Terminal),
        Theme::plain(Scheme::Violet),
    ] {
        fits_in(theme, doc, keys);
    }
}

/// Draws what these keys show, at every size in `theme`. It fails when drawing panics, when a page
/// gives more than it has room for, when a word is too faint to read, or when nothing says that
/// the parts are unknown.
pub(crate) fn fits_in(theme: Theme, doc: &Status, keys: &str) {
    let unread =
        matches!(doc.queue, Part::Unknown { .. }) && matches!(doc.commands, Part::Unknown { .. });
    for (width, height) in SIZES {
        let mut stage = Stage::new(doc.clone()).theme(theme);
        // The keys meet the size they are pressed at.
        stage.styled(width, height);
        stage.press(keys);
        let at = format!("{keys} at {width} by {height} in {theme:?}");
        let buffer = stage.styled(width, height);
        readable(&buffer, &theme, &at);
        room(&mut stage, &at);
        if unread {
            let text = stage.screen(width, height);
            let said = ["unknown", "the store is locked"]
                .iter()
                .any(|w| text.contains(w));
            assert!(said, "{at}: nothing says that it is unknown\n{text}");
        }
    }
}

/// The colour of the empty part of a bar is too faint for a word.
fn readable(buffer: &Buffer, theme: &Theme, at: &str) {
    let faint = theme.rail().fg;
    if theme.is_plain() {
        return;
    }
    for cell in buffer.content() {
        let word = cell.symbol().chars().any(char::is_alphanumeric);
        assert!(
            !word || cell.style().fg != faint,
            "{at}: {:?} is too faint",
            cell.symbol()
        );
    }
}

/// The box of the time line with the table in it, whose numbers would be cut at its edge, or of
/// the graph in its place.
fn picture(cx: &crate::cx::Cx<'_>, run: &crate::app::opened::Opened, size: (u16, u16), at: &str) {
    let plan = crate::shell::opened::Plan::of(cx, run, size);
    let inside = crate::widgets::panel::inner(plan.picture);
    let Some(drawn) = plan.drawn.filter(|_| inside.height > 0) else {
        return;
    };
    let lines = drawn.lines(cx, inside.width);
    assert_eq!(lines.len(), usize::from(inside.height), "{at}: the picture");
    for line in lines {
        assert!(line.width() <= usize::from(inside.width), "{at}: {line}");
    }
}

/// What a page gives must fit what it was offered, because the rest would be lost unseen.
fn room(stage: &mut Stage, at: &str) {
    use crate::shell::layout::{Body, widths};
    use crate::shell::opened::Plan;
    use crate::widgets::panel::SIDES;
    let app = stage.app();
    let (Some(cx), Some(shown)) = (app.cx(), &app.shown) else {
        return;
    };
    if let Some(run) = app.mode.opened() {
        let plan = Plan::of(&cx, run, app.size);
        if plan.tiles.height > 0 {
            let tiles = crate::pages::opened::tiles(&cx, run);
            tiles_fit(tiles, plan.tiles.width, at);
        }
        let room = plan.log_room();
        let log = crate::pages::opened::log(&cx, run, room);
        assert!(log.lines.len() <= usize::from(room.rows), "{at}: the log");
        picture(&cx, run, app.size, at);
        return;
    }
    let tiles = shown.model.tiles(&cx);
    assert!(tiles.len() <= 5, "{at}: {} key numbers", tiles.len());
    let tiled = shown.model.tiled();
    assert_eq!(tiled, !tiles.is_empty(), "{at}: its key numbers");
    let Some(body) = Body::of(app) else {
        return;
    };
    tiles_fit(tiles, body.tiles.width, at);
    box_fits(body.graph, at, |room| {
        shown.model.graph(&cx, room, app.selected())
    });
    box_fits(body.over, at, |room| shown.model.over(&cx, room));
    if let Some(row) = app.selected()
        && body.detail.height > 0
    {
        let room = body.detail_room();
        let detail = shown.model.detail(&cx, row, room);
        assert!(
            detail.lines.len() <= usize::from(room.rows),
            "{at}: the detail"
        );
    }
    for boxed in &body.boxes {
        let columns = &shown.sections[boxed.group].columns;
        let widths = widths(columns, boxed.area.width.saturating_sub(SIDES));
        for row in boxed.rows.iter().take(200) {
            let cells = shown.model.row(
                &cx,
                shown.rows[*row],
                crate::pages::Drawn {
                    columns,
                    widths: &widths,
                },
            );
            assert_eq!(
                cells.len(),
                columns.len(),
                "{at}: a row needs one cell per column"
            );
            assert!(
                !widths.contains(&0),
                "{at}: a column has no room: {widths:?}"
            );
        }
    }
}

/// No title and no word of a key number is cut in a `row` so wide.
fn tiles_fit(tiles: Vec<crate::pages::Tile>, row: u16, at: &str) {
    for (tile, width) in crate::shell::bars::tiles::fitted(tiles, row) {
        let each = usize::from(width.saturating_sub(crate::widgets::panel::SIDES));
        assert!(
            crate::fmt::cells(&tile.label) <= each,
            "{at}: the title {} is cut",
            tile.label
        );
        for text in [&tile.value, &tile.context] {
            assert!(text.width() <= each, "{at}: {} is cut: {text}", tile.label);
            let words = crate::widgets::plain(&text.spans);
            assert!(
                !words.ends_with('…'),
                "{at}: {} cuts its words: {words}",
                tile.label
            );
        }
        let first = tile.label.chars().next();
        assert!(
            first.is_none_or(|c| !c.is_lowercase()),
            "{at}: {} starts small",
            tile.label
        );
    }
}

/// A box over the list gives no more lines than it has, and none wider.
fn box_fits(area: Rect, at: &str, lines: impl Fn(Room) -> Option<Detail>) {
    let room = crate::shell::layout::inner_room(area);
    let Some(told) = (area.height > 0).then(|| lines(room)).flatten() else {
        return;
    };
    assert!(
        told.lines.len() <= usize::from(room.rows),
        "{at}: the rows of {}",
        told.title
    );
    for line in &told.lines {
        assert!(
            line.width() <= usize::from(room.width),
            "{at}: a line of {} is cut: {line}",
            told.title
        );
    }
}
