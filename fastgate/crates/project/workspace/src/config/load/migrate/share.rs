//! The old `[share]`, the most of the machine that one project was to hold. Nothing took its place:
//! the queue divides the machine between all runs, and only the machine's own `[reserve]` keeps a
//! part of it free. So the table is read in no file, and one warning speaks for all of them.

use super::super::LayerKind;
use super::numbers::by_hand;
use crate::config::load::layers::Found;
use crate::config::tree::Node;
use crate::config::tree::source::Source;
use fastgate_diag::{Diagnostic, codes};

pub(in crate::config) const OLD: &str = "share";

/// Takes the table out of `tree`, whatever it holds.
pub(super) fn read(tree: &mut Node, layer: &LayerKind, found: &mut Found) {
    let entry = tree.take(&[OLD]);
    let at = entry.map(|entry| (entry.key_source, layer.clone()));
    found.shares.extend(at);
}

/// The one warning for all of `shares`, at the first of them.
pub(in crate::config::load) fn warning(shares: &[(Source, LayerKind)]) -> Option<Diagnostic> {
    let (first, _) = shares.first()?;
    let many = match shares.len() {
        1 => String::new(),
        count => format!(" in {count} files"),
    };
    let what = format!(
        "`[{OLD}]` is no longer read{many}: a run may use the whole machine except what `[reserve]` in the global config keeps free"
    );
    let warning = Diagnostic::warning(&codes::config::DEPRECATED_KEY, what);
    let layers: Vec<_> = shares.iter().map(|(_, layer)| layer).collect();
    Some(by_hand(first.place(warning, OLD), &layers))
}
