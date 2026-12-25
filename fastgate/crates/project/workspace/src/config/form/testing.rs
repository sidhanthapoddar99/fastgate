//! Reads the text of one config file as its own type, for the tests of what fastgate writes.

use crate::config::de::{Sink, read as typed};
use crate::config::tree::yaml_doc;
use serde::de::DeserializeOwned;

/// `text` as a `T`, which every key and every value in it has to fit.
pub(crate) fn read<T: DeserializeOwned>(text: &str) -> T {
    let node = yaml_doc::parse(text, "file.yaml".as_ref());
    let node = node.unwrap_or_else(|why| panic!("{why}\n{text}"));
    let sink = Sink::default();
    let held = typed(&node, "", &sink);
    assert!(sink.is_empty(), "{:#?}\n{text}", sink.into_diagnostics());
    held.expect("a value without a fault")
}
