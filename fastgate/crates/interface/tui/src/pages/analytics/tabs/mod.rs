//! The five tabs, each made from the answer of its own command.

pub(super) mod compare;
pub(super) mod failures;
pub(super) mod reuse;
pub(super) mod summary;
pub(super) mod waits;

use crate::model::study::View;

/// The key numbers of a tab, which stand with their names while the runs are being read.
pub(super) fn names(view: View) -> [&'static str; 5] {
    match view {
        View::Summary => summary::NAMES,
        View::Compare => compare::NAMES,
        View::Waits => waits::NAMES,
        View::Reuse => reuse::NAMES,
        View::Failures => failures::NAMES,
    }
}
