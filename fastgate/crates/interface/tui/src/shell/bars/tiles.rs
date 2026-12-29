//! The key numbers at the top of a page: how wide each box is, and which of its titles it says.

use crate::cx::Cx;
use crate::fmt;
use crate::pages::Tile;
use crate::theme::Role;
use crate::widgets::panel::{self, Head, SIDES};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;

/// What a title is called where the row of key numbers has no room for all of it. A title that is
/// not here is short enough for the smallest window.
const SHORT: &[(&str, &str)] = &[
    ("Best single change", "Best change"),
    ("Build against test", "Build, test"),
    ("Build folders", "Builds"),
    ("Busy threads", "Threads"),
    ("Command to verdict", "Run time"),
    ("Could not run", "Not run"),
    ("Failing now", "Failing"),
    ("Getting slower", "Slower"),
    ("Most memory", "Memory"),
    ("New today", "New"),
    ("Saved by reuse", "Saved"),
    ("Sometimes fails", "Sometimes"),
    ("Tests not repeated", "Not repeated"),
    ("Tests run", "Tests"),
    ("Their core time", "Core time"),
    ("Threads busy", "Threads"),
    ("Threads kept busy", "Threads"),
    ("Threads used", "Threads"),
    ("Time spent", "Time"),
    ("Time they ran", "Time"),
    ("Time they took", "Time"),
    ("Unused builds", "Unused"),
    ("Usual whole time", "Usual time"),
    ("Waited in line", "Waited"),
    ("Without a cause", "No cause"),
    ("Written to disk", "Written"),
];

/// The short form of a title, or the title itself.
pub(crate) fn short_title(title: &str) -> &str {
    let found = SHORT.iter().find(|(long, _)| *long == title);
    found.map_or(title, |(_, short)| short)
}

/// The key numbers, each in a small box of the same width: the label on its edge, the value,
/// and what to hold it against.
pub(crate) fn tiles(cx: &Cx<'_>, tiles: Vec<Tile>, buf: &mut Buffer, area: Rect) {
    let t = cx.theme;
    let mut x = area.x;
    for (tile, width) in fitted(tiles, area.width) {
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

/// Each box of key numbers with its width, a gap between two. Each gets what its words need and
/// the rest is shared out evenly. Without room for that the titles take their short forms, as many
/// as it needs. Where the words do not fit even so, every box is as wide as the others, which is
/// the room the page fitted its words to.
pub(crate) fn fitted(mut tiles: Vec<Tile>, width: u16) -> Vec<(Tile, u16)> {
    let count = u16::try_from(tiles.len()).unwrap_or(1).max(1);
    let room = width.saturating_sub(count - 1);
    shorten(&mut tiles, room);
    let need: Vec<u16> = tiles.iter().map(need).collect();
    let needed = sum(&need);
    let mut widths: Vec<u16> = match needed <= room {
        true => {
            let spare = (room - needed) / count;
            need.iter().map(|n| n + spare).collect()
        }
        false => short(&need, &tiles, room),
    };
    // What rounding leaves goes to the last, so the row ends at the page's edge.
    let used: u16 = widths.iter().sum();
    if let Some(last) = widths.last_mut() {
        *last += room.saturating_sub(used);
    }
    tiles.into_iter().zip(widths).collect()
}

/// Gives titles their short forms until the row holds every box: first the one that wins the most.
fn shorten(tiles: &mut [Tile], room: u16) {
    while sum(&tiles.iter().map(need).collect::<Vec<_>>()) > room {
        let wins = |tile: &Tile| fmt::cells(&tile.label) - fmt::cells(short_title(&tile.label));
        let Some(most) = tiles.iter_mut().max_by_key(|tile| wins(tile)) else {
            return;
        };
        if wins(most) == 0 {
            return;
        }
        most.label = short_title(&most.label).to_owned();
    }
}

fn sum(widths: &[u16]) -> u16 {
    widths.iter().fold(0, |a, n| a.saturating_add(*n))
}

/// The box that holds a tile's title and words whole.
fn need(tile: &Tile) -> u16 {
    // The title stands two cells in with a space after it, as the words inside do.
    boxed((fmt::cells(&tile.label) + 1).max(words(tile)))
}

fn words(tile: &Tile) -> usize {
    tile.value.width().max(tile.context.width())
}

fn boxed(cells: usize) -> u16 {
    u16::try_from(cells)
        .unwrap_or(u16::MAX)
        .saturating_add(SIDES)
}

/// Tiles that do not all fit: each first gets the words inside it whole, because a cut number
/// says something wrong, then the rest of the row goes to the titles that are cut most. Where even
/// the words do not fit, an even share, which is the room each page fits its words to.
fn short(need: &[u16], tiles: &[Tile], room: u16) -> Vec<u16> {
    let count = u16::try_from(tiles.len()).unwrap_or(1).max(1);
    let mut widths: Vec<u16> = tiles.iter().map(|tile| boxed(words(tile))).collect();
    let least = sum(&widths);
    if least > room {
        return vec![room / count; tiles.len()];
    }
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
