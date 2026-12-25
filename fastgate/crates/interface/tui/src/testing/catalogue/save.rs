//! What a save does to the story's settings.

use crate::catalogue::{Catalogue, Change, From, Held, Layer, Saved, Value};

/// The value as JSON writes it on one line.
fn written(value: &Value) -> String {
    match value {
        Value::Flag(on) => on.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Text(text) => format!("{text:?}"),
        Value::List(items) => {
            let items: Vec<String> = items.iter().map(|i| format!("{i:?}")).collect();
            format!("[{}]", items.join(", "))
        }
    }
}

/// Saves into the story's settings as the program would: refused where the layer may not hold
/// the key, a no-op where the file already says so.
pub(crate) fn save(
    catalogue: &mut Catalogue,
    layer: Layer,
    key: &str,
    change: Change,
) -> Result<Saved, String> {
    let entry = catalogue.entries.iter_mut().find(|e| e.key == key);
    let entry = entry.ok_or_else(|| format!("fastgate has no setting {key}"))?;
    let file = entry.file(layer).map(str::to_owned);
    let file = file.ok_or_else(|| format!("{key} cannot be set in the {} file", layer.name()))?;
    let was = entry.set.iter().position(|h| h.from == From::Layer(layer));
    let now = match change {
        Change::Set(value) => Some(Held {
            value: written(&value),
            from: From::Layer(layer),
            file: format!("{file}:1"),
        }),
        Change::Remove => None,
    };
    let changed = was.map(|at| &entry.set[at]).map(|h| &h.value) != now.as_ref().map(|h| &h.value);
    if let Some(at) = was {
        entry.set.remove(at);
    }
    if let Some(now) = now {
        // Env and flags stand above every file; a file's place among the others is its layer's.
        let above = entry.set.iter().take_while(|h| match &h.from {
            From::Layer(other) => *other > layer,
            _ => true,
        });
        let at = above.count();
        entry.set.insert(at, now);
    }
    Ok(Saved {
        file,
        changed,
        in_force: entry.in_force(),
    })
}
