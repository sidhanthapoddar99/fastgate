//! The cells of a list's columns: how many they need, and how many each one gets.

use crate::pages::{Column, Size};

/// The cells between two columns: one in a list beside a detail, where every cell counts.
pub(crate) fn gap(whole: u16) -> u16 {
    if whole < 64 { 1 } else { 2 }
}

/// The cells `columns` need side by side, with the gaps a list of that many cells has. A column
/// that takes the rest counts as none.
pub(crate) fn needs(columns: &[Column]) -> u16 {
    let fixed: u16 = columns
        .iter()
        .map(|c| match c.size {
            Size::Cells(n) => n,
            Size::Rest => 0,
        })
        .sum();
    let between =
        |whole: u16| gap(whole) * u16::try_from(columns.len().saturating_sub(1)).unwrap_or(0);
    // The gap grows with the list, so ask again at the width first found.
    fixed + between(fixed + between(0))
}

/// How many cells each column has: what it asks for, and the rest for the one that takes it.
/// Two spaces stand between columns.
pub(crate) fn widths(columns: &[Column], whole: u16) -> Vec<u16> {
    let between = gap(whole) * u16::try_from(columns.len().saturating_sub(1)).unwrap_or(0);
    let cells = |rest: u16| {
        columns.iter().map(move |c| match c.size {
            Size::Cells(n) => n,
            Size::Rest => rest,
        })
    };
    let asked: u16 = cells(0).sum();
    cells(whole.saturating_sub(asked + between)).collect()
}
