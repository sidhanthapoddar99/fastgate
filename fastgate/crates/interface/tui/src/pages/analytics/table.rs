//! What a tab is made of: key numbers, a box of bars, and lists. A tab only fills these in, so all
//! five are drawn by one piece of code.

use crate::pages::lists::facts::Group;
use crate::pages::lists::{List, Number};
use ratatui::style::Style;

/// One tab with the numbers of its answer.
#[derive(Default)]
pub(super) struct Tab {
    pub(super) numbers: Vec<Number>,
    pub(super) bars: Option<Bars>,
    pub(super) lists: Vec<List>,
    /// What stands in place of the lists when they are all empty.
    pub(super) nothing: String,
}

/// Parts of a whole, each on a line of its own with its name, and facts beside them.
pub(super) struct Bars {
    pub(super) title: String,
    pub(super) rows: Vec<Bar>,
    pub(super) facts: Vec<Group>,
}

pub(super) struct Bar {
    pub(super) name: String,
    /// Shares of one whole, side by side. Empty: it is not known.
    pub(super) shares: Vec<(f64, Style)>,
    /// What stands after the bar, in columns.
    pub(super) says: Vec<String>,
}
