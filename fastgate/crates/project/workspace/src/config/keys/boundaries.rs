//! `[boundaries]`: the settings every `[boundary.<name>]` inherits unless it sets its own.

use crate::config::de::Sourced;
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `[boundaries]`: settings every boundary inherits. It names no paths; each `[boundary.<name>]`
/// does, and a setting there wins over the same setting here.
#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct BoundariesSection {
    /// Whether documentation counts as an input of every boundary: `exclude`, the default, leaves
    /// Markdown, `docs/` folders, README, LICENSE and CHANGELOG out; `include` counts them like
    /// any other file. A boundary's own `docs` wins.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docs: Option<Sourced<Docs>>,
}

/// Whether documentation counts as an input of a boundary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "kebab-case")]
pub enum Docs {
    /// Leave documentation out: an edit to it selects no test and keeps every pass. An `include`
    /// or a target's `reads` still counts the doc it names.
    #[default]
    Exclude,
    /// Count documentation like any other file of the boundary.
    Include,
}

/// The boundary's schema with each key also taking the word that points it at the settings file:
/// `"fastgate.file"` for a list the file's section holds, `"fastgate.settings"` for any other key.
#[cfg(feature = "schema")]
pub(crate) fn pointer_words(schema: &mut schemars::Schema) {
    use crate::config::load::settings_file::{FILE_WORD, LISTS, SETTINGS_WORD};
    let Some(properties) = schema
        .get_mut("properties")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return;
    };
    for (key, property) in properties.iter_mut() {
        let word = if LISTS.contains(&key.as_str()) {
            FILE_WORD
        } else {
            SETTINGS_WORD
        };
        let own = std::mem::take(property);
        let mut wrapped = serde_json::json!({"anyOf": [own.clone(), {"const": word}]});
        for kept in ["description", "default"] {
            if let Some(value) = own.get(kept) {
                wrapped[kept] = value.clone();
            }
        }
        *property = wrapped;
    }
}

impl BoundariesSection {
    /// The docs setting of a boundary that sets `own`: its own, else this block's, else `exclude`.
    pub fn docs(&self, own: Option<&Sourced<Docs>>) -> Docs {
        own.or(self.docs.as_ref())
            .map_or(Docs::Exclude, |docs| docs.value)
    }
}
