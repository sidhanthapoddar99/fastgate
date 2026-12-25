//! What is left to do when every new file is written.

mod commands;
mod names;
mod off;
mod silent;

use super::draft::Draft;
use super::plan::Plan;

pub(super) fn write(draft: &mut Draft<'_>, plan: &Plan<'_>) {
    silent::write(draft, plan);
    commands::unwrap(draft);
    names::write(draft);
    off::write(draft);
}
