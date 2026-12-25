//! The config fault for a duration at a key.

use crate::config::tree::source::Source;
use crate::config::tree::{Node, Value, join_key};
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

/// The fault for the value `name` in the table `node` at `key`. A YAML file has a number for it as
/// it is written. Any other value of the wrong type was reported already.
pub fn fault_in(node: &Node, key: &str, name: &str) -> Option<Diagnostic> {
    let value = node.at(&[name])?;
    let text = match (&value.written, &value.value) {
        (Some(text), _) | (None, Value::String(text)) => text,
        _ => return None,
    };
    fault(text, &value.source, &join_key(key, name))
}
