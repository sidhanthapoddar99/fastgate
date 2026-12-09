//! The config fault for an amount: a thread count, a memory size or a percentage at a key.

use crate::config::tree::source::Source;
use fastgate_base::amount::{Unit, parse};
use fastgate_diag::{Diagnostic, codes};

/// The fault for a text at a key that is not an amount of `unit`, or `None` when it is one.
pub fn fault(text: &str, unit: Unit, source: &Source, key: &str) -> Option<Diagnostic> {
    let why = parse(text, unit).err()?;
    let diag = Diagnostic::error(
        &codes::queue::BAD_AMOUNT,
        format!("`{key}`: `{text}` is not {}: {why}", noun(unit)),
    );
    Some(source.place(diag, key))
}

fn noun(unit: Unit) -> &'static str {
    match unit {
        Unit::Threads => "a thread count or a percentage",
        Unit::Memory => "a memory size or a percentage",
        Unit::Percent => "a percentage",
    }
}
