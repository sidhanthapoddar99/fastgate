//! The boxes of a list, one under the other in the rows the list has.

use super::{Boxed, Piece};
use crate::app::Shown;
use crate::widgets::panel::EDGES;
use ratatui::layout::Rect;

/// The sections that have rows, each with its rows as places among the listed ones.
pub(crate) fn groups(shown: &Shown) -> Vec<(usize, Vec<usize>)> {
    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for row in 0..shown.rows.len() {
        let group = shown.group_of(row);
        match groups.last_mut() {
            Some((g, rows)) if *g == group => rows.push(row),
            _ => groups.push((group, vec![row])),
        }
    }
    groups
}

/// The rows a later box keeps whole.
const FEW: usize = 3;

/// The boxes one above the other. Where the selected row's box has no room, those after it give
/// way and then those before it, so the row a person chose stays in sight.
pub(super) fn stack(
    shown: &Shown,
    groups: &[(usize, Vec<usize>)],
    area: Rect,
    at: Option<usize>,
    top: usize,
) -> Vec<Boxed> {
    let boxes = stack_all(shown, groups, area, at, top);
    let holds = |boxes: &[Boxed]| at.is_none_or(|at| boxes.iter().any(|b| b.rows.contains(&at)));
    let chosen = at.and_then(|at| groups.iter().position(|g| g.1.contains(&at)));
    let Some(chosen) = chosen.filter(|_| !holds(&boxes)) else {
        return boxes;
    };
    // The boxes after it go first, because what stands above is what a page says first.
    for first in 0..=chosen {
        for end in (chosen + 1..=groups.len()).rev() {
            let fewer = stack_all(shown, &groups[first..end], area, at, top);
            if holds(&fewer) {
                return fewer;
            }
        }
    }
    boxes
}

/// The lines a box needs for all its rows: its edges, its head and the rows.
pub(super) fn need(shown: &Shown, (g, rows): &(usize, Vec<usize>)) -> u16 {
    let head = u16::from(shown.sections.get(*g).is_some_and(|s| s.head));
    EDGES + head + u16::try_from(rows.len()).unwrap_or(u16::MAX)
}

/// Boxes one under the other in `area`. Each takes what its rows need and the last one takes the
/// rest; when not all fit, each box keeps at least a row and shows the selected one.
pub(super) fn stack_all(
    shown: &Shown,
    groups: &[(usize, Vec<usize>)],
    area: Rect,
    at: Option<usize>,
    top: usize,
) -> Vec<Boxed> {
    let head = |g: usize| u16::from(shown.sections.get(g).is_some_and(|s| s.head));
    let need = |group: &(usize, Vec<usize>)| need(shown, group);
    let least = |(g, _): &(usize, Vec<usize>)| EDGES + head(*g) + 1;
    // A later box of a few rows, such as a total, keeps them all, so the boxes before it give way.
    let kept = |group: &(usize, Vec<usize>)| match group.1.len() <= FEW {
        true => need(group),
        false => least(group),
    };
    let mut boxes = Vec::new();
    let mut y = area.y;
    for (n, group) in groups.iter().enumerate() {
        let after: u16 = groups[n + 1..].iter().map(kept).sum();
        let left = area.bottom().saturating_sub(y);
        // Without room for every box the first ones stay whole and the later ones give way.
        let after = if left >= least(group) + after {
            after
        } else {
            0
        };
        let last = n + 1 == groups.len();
        let height = match last {
            true => left,
            false => {
                let whole: u16 = groups[n + 1..].iter().map(need).sum();
                let share = shown.sections.get(group.0).and_then(|s| s.share);
                let share = share.map_or(left, |part| area.height * part / 100);
                let most = share.max(left.saturating_sub(whole)).max(least(group));
                need(group).min(left.saturating_sub(after)).min(most)
            }
        };
        if height < least(group) {
            break;
        }
        let rect = Rect { y, height, ..area };
        let top = if last { top } else { 0 };
        boxes.push(boxed(group, rect, head(group.0) > 0, (at, top)));
        y += height;
    }
    boxes
}

/// One box in its area, with the rows that have room in it, the selected one among them.
fn boxed(
    (group, rows): &(usize, Vec<usize>),
    area: Rect,
    head: bool,
    (at, top): (Option<usize>, usize),
) -> Boxed {
    let room = usize::from(area.height - EDGES - u16::from(head));
    let selected = at.and_then(|at| rows.iter().position(|r| *r == at));
    let first = window(rows.len(), room, top, selected);
    let end = (first + room).min(rows.len());
    let head = head.then_some(Piece::Head);
    let rows_in = rows[first..end].iter().map(|r| Piece::Row(*r));
    Boxed {
        group: *group,
        area,
        lines: head.into_iter().chain(rows_in).collect(),
        rows: rows.clone(),
        top: first,
        limited: false,
        sum: false,
    }
}

/// The boxes take only what their rows need, so what stands under them starts where they end.
pub(super) fn fit_exactly(boxes: &mut [Boxed]) {
    let mut y = boxes.first().map_or(0, |b| b.area.y);
    for b in boxes.iter_mut() {
        let height = EDGES + u16::try_from(b.lines.len()).unwrap_or(0);
        b.area = Rect {
            y,
            height: height.min(b.area.height),
            ..b.area
        };
        y += b.area.height;
    }
}

/// The first row in view of `count` rows in `room` lines. It moves only as far as the selected
/// row needs, and back up while the end stays in view.
pub(super) fn window(count: usize, room: usize, before: usize, selected: Option<usize>) -> usize {
    let most = count.saturating_sub(room);
    let mut top = before.min(most);
    if let Some(at) = selected {
        top = top.min(at).max((at + 1).saturating_sub(room));
    }
    top.min(most)
}
