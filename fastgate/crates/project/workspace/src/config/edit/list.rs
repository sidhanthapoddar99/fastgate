//! A list with one line for each item: the lines that stay are not touched, so each keeps its
//! comment.

use super::places::{Field, Held, Place};
use super::{ByHand, Splice, newline, place, written};
use serde_json::Value as Json;
use std::ops::Range;

/// What makes the list of `field`, whose items stand on lines of their own, hold `new`.
pub(super) fn changed(
    text: &str,
    field: &Field,
    items: &[Place],
    new: &[Json],
) -> Result<Vec<Splice>, ByHand> {
    let mut old: Vec<(&Json, Range<usize>)> = Vec::new();
    for item in items {
        let line = place::line_of(text, item.start);
        let alone = text[line.start..item.start].trim() == "-" && line.end >= item.end;
        match &item.held {
            Held::One(value) if alone => old.push((value, line)),
            _ => {
                return Err(ByHand::at(
                    item.line,
                    "the list holds more than plain words",
                ));
            }
        }
    }
    let gone = |line: &Range<usize>| Splice {
        at: line.clone(),
        with: String::new(),
    };
    if new.is_empty() {
        let behind = place::behind_colon(text, field)?;
        let empty = Splice {
            at: behind..behind,
            with: " []".to_owned(),
        };
        let lines = old.iter().map(|(_, line)| gone(line));
        return Ok(lines.chain([empty]).collect());
    }
    let values: Vec<&Json> = old.iter().map(|(value, _)| *value).collect();
    let stays = common(&values, new);
    let lost = |at: usize| !stays.iter().any(|(stay, _)| *stay == at);
    let lines = old.iter().enumerate();
    let lines = lines.filter(|(at, _)| lost(*at));
    let mut splices: Vec<_> = lines.map(|(_, (_, line))| gone(line)).collect();
    let mut at = old[0].1.start;
    let dash = &text[at..items[0].start];
    let mut with = String::new();
    for (index, value) in new.iter().enumerate() {
        match stays.iter().find(|(_, stay)| *stay == index) {
            Some((stay, _)) => {
                splices.extend(more(at, &mut with));
                at = old[*stay].1.end;
            }
            None => with.push_str(&format!("{dash}{}{}", written(value), newline(text))),
        }
    }
    splices.extend(more(at, &mut with));
    Ok(splices)
}

fn more(at: usize, with: &mut String) -> Option<Splice> {
    let with = std::mem::take(with);
    (!with.is_empty()).then_some(Splice { at: at..at, with })
}

/// The longest run of items that both lists have in the same order, as their places in both.
fn common(old: &[&Json], new: &[Json]) -> Vec<(usize, usize)> {
    let mut best = vec![vec![0_usize; new.len() + 1]; old.len() + 1];
    for (a, left) in old.iter().enumerate().rev() {
        for (b, right) in new.iter().enumerate().rev() {
            best[a][b] = match *left == right {
                true => best[a + 1][b + 1] + 1,
                false => best[a + 1][b].max(best[a][b + 1]),
            };
        }
    }
    let (mut a, mut b) = (0, 0);
    let mut out = Vec::new();
    while a < old.len() && b < new.len() {
        if *old[a] == new[b] {
            out.push((a, b));
            (a, b) = (a + 1, b + 1);
        } else if best[a + 1][b] >= best[a][b + 1] {
            a += 1;
        } else {
            b += 1;
        }
    }
    out
}
