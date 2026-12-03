//! The rules every seal keeps, checked once when it is opened or built: every range lies inside
//! its column, children follow their parent, and posting lists are sorted, so no accessor can read
//! past a column and a binary search over the lists finds every label.

use super::layout::{Column, Layout};
use super::records::{LIST, ListRow, NODE, Node, TARGET, TargetRow, UNIT, Unit};
use super::{CASE, MAX_CASES};
use crate::le;

pub(crate) fn all(body: &[u8], layout: &Layout) -> Result<(), &'static str> {
    let col = |c: Column| layout.column(body, c);
    let counts = layout.counts;
    labels(col(Column::LabelStarts), col(Column::LabelBytes).len())?;
    nodes(col(Column::Nodes), counts.labels as usize)?;
    units(col(Column::Units), counts.nodes)?;
    let lists = Lists {
        rows: col(Column::Lists),
        postings: col(Column::Postings),
        labels: counts.labels,
    };
    targets(
        col(Column::Targets),
        col(Column::Cases).len() / CASE,
        &lists,
    )
}

/// Each label starts where the one before it ended or later, inside the label bytes.
fn labels(starts: &[u8], names: usize) -> Result<(), &'static str> {
    let mut previous = 0usize;
    for start in starts.as_chunks::<4>().0 {
        let start = le::u32_at(start, 0).ok_or("a short label start")? as usize;
        if start < previous || start > names {
            return Err("a label's name lies outside the label bytes");
        }
        previous = start;
    }
    Ok(())
}

fn nodes(column: &[u8], labels: usize) -> Result<(), &'static str> {
    let count = column.len() / NODE;
    for (id, bytes) in column.as_chunks::<NODE>().0.iter().enumerate() {
        let node = Node::decode(bytes).ok_or("a short node")?;
        let children_follow = node.children.count == 0 || node.children.first as usize > id;
        if node.label as usize >= labels
            || node.entries.end_within(labels).is_none()
            || node.children.end_within(count).is_none()
            || !children_follow
        {
            return Err("a node names a label or a child outside the seal, or a child before it");
        }
    }
    Ok(())
}

fn units(column: &[u8], nodes: u32) -> Result<(), &'static str> {
    for bytes in column.as_chunks::<UNIT>().0 {
        let unit = Unit::decode(bytes).ok_or("a unit names a pass in no place")?;
        if unit.root >= nodes {
            return Err("a unit's root node is outside the seal");
        }
    }
    Ok(())
}

/// The posting lists every target's rows point into.
struct Lists<'a> {
    rows: &'a [u8],
    postings: &'a [u8],
    labels: u32,
}

fn targets(column: &[u8], cases: usize, lists: &Lists<'_>) -> Result<(), &'static str> {
    for bytes in column.as_chunks::<TARGET>().0 {
        let row = TargetRow::decode(bytes).ok_or("a short target")?;
        if row.cases.count as usize > MAX_CASES || row.cases.end_within(cases).is_none() {
            return Err("a target's cases lie outside the cases column");
        }
        let end = row
            .lists
            .end_within(lists.rows.len() / LIST)
            .ok_or("a target's posting lists lie outside the seal")?;
        let rows = &lists.rows[row.lists.first as usize * LIST..end * LIST];
        target_lists(rows, row.cases.count, lists)?;
    }
    Ok(())
}

/// One target's lists: labels strictly ascending and inside the seal, and each list's case
/// numbers strictly ascending and below the target's case count.
fn target_lists(rows: &[u8], cases: u32, lists: &Lists<'_>) -> Result<(), &'static str> {
    let mut previous: Option<u32> = None;
    for bytes in rows.as_chunks::<LIST>().0 {
        let row = ListRow::decode(bytes).ok_or("a short posting list")?;
        if row.label >= lists.labels || previous.is_some_and(|p| p >= row.label) {
            return Err("a target's posting lists are not in ascending label order");
        }
        previous = Some(row.label);
        let end = row
            .postings
            .end_within(lists.postings.len() / 2)
            .ok_or("a posting list past the postings")?;
        postings(
            &lists.postings[row.postings.first as usize * 2..end * 2],
            cases,
        )?;
    }
    Ok(())
}

fn postings(list: &[u8], cases: u32) -> Result<(), &'static str> {
    let mut previous: Option<u16> = None;
    for bytes in list.as_chunks::<2>().0 {
        let case = le::u16_at(bytes, 0).ok_or("a short posting")?;
        if u32::from(case) >= cases || previous.is_some_and(|p| p >= case) {
            return Err("a posting list is not ascending case numbers of its target");
        }
        previous = Some(case);
    }
    Ok(())
}
