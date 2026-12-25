//! The settings of the computer alone, beside a project in the form of fastgate 0.8.

use super::{Row, dotted, json_leaves, mask, node_at, secret_path};
use crate::config::keys::global::{MACHINE_KEYS, PASS_LIMIT, SHARED_SECTIONS};
use crate::config::load::LoadedGlobal;
use crate::config::tree::join_key;
use crate::config::tree::source::Source;
use serde_json::Value as Json;

/// The keys that hold for the whole machine, which no project can set: every one with a value, set
/// or not. The keys that projects share are in [`effective`] already.
pub fn global(loaded: &LoadedGlobal) -> Result<Vec<Row>, String> {
    let mut typed = serde_json::to_value(&loaded.global).map_err(|e| e.to_string())?;
    if let Json::Object(sections) = &mut typed {
        sections.retain(|name, section| machine_part(name, section));
        if let Some(Json::Object(retention)) = sections.get_mut(PASS_LIMIT[0]) {
            retention.remove(PASS_LIMIT[1]);
        }
    }
    let mut rows = Vec::new();
    json_leaves(&typed, &mut Vec::new(), &mut |path, value| {
        let set = node_at(&loaded.tree, path);
        rows.push(Row {
            key: dotted(path),
            value: value.clone(),
            source: set.map_or(Source::Default, |n| n.source.clone()),
            from_key: None,
            overrides: Vec::new(),
            secret: secret_path(path),
        });
    });
    mask(&mut rows);
    Ok(rows)
}

/// Takes the keys that projects share out of a section of the global config, and says whether any
/// key is left.
fn machine_part(name: &str, section: &mut Json) -> bool {
    if !SHARED_SECTIONS.contains(&name) {
        return true;
    }
    let Json::Object(keys) = section else {
        return false;
    };
    keys.retain(|key, _| MACHINE_KEYS.contains(&join_key(name, key).as_str()));
    !keys.is_empty()
}
