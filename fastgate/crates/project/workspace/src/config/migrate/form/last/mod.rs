//! What is left to do when every new file is written.

mod commands;
mod names;

use super::draft::Draft;

pub(super) fn write(draft: &mut Draft<'_>) {
    commands::unwrap(draft);
    names::write(draft);
}
