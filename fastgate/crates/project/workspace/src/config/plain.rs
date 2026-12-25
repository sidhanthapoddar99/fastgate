//! The values of a config file alone, for a reader that needs no places and no types.

use super::tree::yaml_doc;
use std::path::Path;

/// Every value of a YAML file as the config reads it, or `None` when it is no such file.
pub fn yaml_values(text: &str) -> Option<serde_json::Value> {
    let node = yaml_doc::parse_file(text, Path::new("")).ok()?;
    Some(node.to_json())
}
