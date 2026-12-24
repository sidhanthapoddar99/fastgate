//! The box over the lists: a bar for each part of a whole, with its numbers after it, and at the
//! right the facts about the runs that were read, where the box has room for both.

use super::table::{Bar, Bars};
use crate::cx::Cx;
use crate::fmt;
use crate::pages::lists::facts;
use crate::pages::{Detail, Room};
use crate::theme::Role;
use crate::widgets::bar::{bar, parts};
use crate::widgets::panel::EDGES;
use crate::widgets::{halves, label};
use ratatui::text::{Line, Span};

/// The facts stand beside the bars only in a box of so many cells.
const BESIDE: u16 = 120;
/// The part of the box that the bars then have, in percent.
const SPLIT: u16 = 60;
/// A longer bar shows no more.
const LONGEST: u16 = 60;

pub(super) fn draw(cx: &Cx<'_>, bars: &Bars, room: Room) -> Detail {
    let beside = room.width >= BESIDE;
    let width = match beside {
        true => room.width * SPLIT / 100,
        false => room.width,
    };
    let mut lines = lines(cx, &bars.rows, width);
    if beside {
        let facts = facts::lines(cx.theme, &bars.facts, room.width - width - 2);
        lines = halves(lines, facts, width + 2);
    }
    lines.truncate(usize::from(room.rows));
    Detail::titled(cx, bars.title.clone(), "", lines)
}

/// The rows of the box, its edges included. The facts beside the bars can need more than they do.
pub(super) fn rows(cx: &Cx<'_>, bars: &Bars) -> u16 {
    let of = |lines: usize| u16::try_from(lines).unwrap_or(u16::MAX);
    let beside = match cx.wide >= BESIDE {
        true => bars.facts.iter().filter(|group| !group.is_empty()),
        false => return of(bars.rows.len()).saturating_add(EDGES),
    };
    let (facts, groups) = beside.fold((0, 0), |(facts, groups), group| {
        (facts + group.len(), groups + 1)
    });
    let facts = facts + usize::saturating_sub(groups, 1);
    of(facts.max(bars.rows.len())).saturating_add(EDGES)
}

fn lines(cx: &Cx<'_>, bars: &[Bar], width: u16) -> Vec<Line<'static>> {
    let cells = |text: &String| u16::try_from(fmt::cells(text)).unwrap_or(u16::MAX);
    let names = bars.iter().map(|bar| cells(&bar.name)).max().unwrap_or(0) + 2;
    let columns = bars.iter().map(|bar| bar.says.len()).max().unwrap_or(0);
    let widest = |at: usize| {
        let says = bars.iter().filter_map(|bar| bar.says.get(at));
        says.map(cells).max().unwrap_or(0)
    };
    let says: Vec<u16> = (0..columns).map(widest).collect();
    let taken: u16 = names + says.iter().map(|says| says + 2).sum::<u16>();
    let long = width.saturating_sub(taken).min(LONGEST);
    let line = |of: &Bar| {
        let mut spans = match of.shares.is_empty() {
            true => bar(cx.theme, None, long),
            false => parts(cx.theme, &of.shares, long),
        };
        for (text, width) in of.says.iter().zip(&says) {
            let width = usize::from(*width) + 2;
            let pad = width.saturating_sub(fmt::cells(text));
            spans.push(Span::raw(" ".repeat(pad)));
            spans.push(cx.theme.span(Role::Text, text.clone()));
        }
        label(cx.theme, &of.name, names, spans)
    };
    bars.iter().map(line).collect()
}
