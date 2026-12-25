//! `config show` for a project with the files of `.fastgate/`, in the words of those files.

use super::{Row, Shadow};
use crate::config::load::Loaded;
use crate::config::tree::join_index;
use crate::config::view::files::{Values, dotted, shown};

/// Every value that a file, a variable or a flag sets, with its place and the values it beat.
pub(super) fn set_values(loaded: &Loaded) -> Vec<Row> {
    let values = Values::from(loaded);
    let mut rows = Vec::new();
    values.each(&mut |names, entry, node| {
        // The entries of a list of tables all count, whichever file they stand in.
        let beaten = match entry {
            Some(_) => Vec::new(),
            None => values.beaten(names, node),
        };
        let beaten = beaten.into_iter();
        let key = dotted(names);
        rows.push(Row {
            key: entry.map_or_else(|| key.clone(), |at| join_index(&key, at)),
            value: shown(node, names),
            source: node.source.clone(),
            from_key: None,
            overrides: beaten
                .map(|node| Shadow {
                    value: shown(node, names),
                    source: node.source.clone(),
                })
                .collect(),
            secret: false,
        });
    });
    rows
}

/// The same, with the normal value of each key that nothing sets and the value that a key takes
/// from a wider place. A key whose normal value is nothing is left out.
#[cfg(feature = "schema")]
pub(super) fn effective(loaded: &Loaded) -> Vec<Row> {
    use crate::config::view::files::{held::held, unset::unset};
    let values = Values::from(loaded);
    let mut rows = set_values(loaded);
    for (at, shape) in unset(&values) {
        let (Some(held), _) = held(&values, &at, &shape) else {
            continue;
        };
        let nothing = match &held.value {
            serde_json::Value::Array(items) => items.is_empty(),
            serde_json::Value::Object(keys) => keys.is_empty(),
            _ => false,
        };
        if !nothing {
            rows.push(Row {
                key: at.dotted(),
                value: held.value,
                source: held.source,
                from_key: held.from_key,
                overrides: Vec::new(),
                secret: false,
            });
        }
    }
    rows.sort_by(|a, b| a.key.cmp(&b.key));
    rows
}
