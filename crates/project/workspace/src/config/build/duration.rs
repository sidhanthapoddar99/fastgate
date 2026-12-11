//! The config fault for a duration at a key.

use crate::config::tree::source::Source;
use fastgate_base::duration::parse;
use fastgate_diag::{Diagnostic, codes};

/// The fault for a text at a key that is not a duration, or `None` when it is one.
pub fn fault(text: &str, source: &Source, key: &str) -> Option<Diagnostic> {
    let why = parse(text).err()?;
    let diag = Diagnostic::error(
        &codes::config::BAD_DURATION,
        format!("`{key}`: `{text}` is not a duration: {why}"),
    );
    Some(source.place(diag, key))
}
