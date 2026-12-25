//! What a project takes from the machine's own config, as its passes count it. The rest of that
//! file says how the machine works, such as whether the run graph decides, and never what a check
//! finds. A pass that counted it would hide a failure: one from under another setting has another
//! key, so the older pass would answer again as soon as the setting is back.

use super::{ConfigFile, LayerKind, Loaded, shared};
use crate::config::keys::global::PRINTED_SECTIONS;
use crate::config::tree::Node;
use serde_json::Value;

impl Loaded {
    /// The settings that the checks of every project take from the machine's file, as one text. It is
    /// empty when there are none, with or without a file.
    pub fn from_machine(&self) -> &str {
        self.from_machine.get_or_init(|| {
            let global = (self.layers.iter()).find(|layer| layer.kind == LayerKind::Global);
            global.map(|layer| taken(&layer.tree)).unwrap_or_default()
        })
    }

    /// Whether `file` is one of the machine's, whose settings [`Self::from_machine`] gives.
    pub(super) fn is_machine_file(&self, file: &std::path::Path) -> bool {
        self.consulted_files.get(file) == Some(&ConfigFile::Machine)
    }
}

fn taken(global: &Node) -> String {
    let Value::Object(mut taken) = shared(global).to_json() else {
        return String::new();
    };
    taken.retain(|section, keys| {
        !PRINTED_SECTIONS.contains(&section.as_str())
            && keys.as_object().is_none_or(|keys| !keys.is_empty())
    });
    match taken.is_empty() {
        true => String::new(),
        false => Value::Object(taken).to_string(),
    }
}
