//! What a run or gate report says about how its unit held its limits: the optional `limits`
//! object, whose `text` is the one line the report's text gives before its verdict, and each
//! target's optional `memory_note`. A report reads both from the unit's limits read back and its
//! evidence, never from what the host declares, and a backend whose reports name no limits gives
//! neither, so its report keeps every byte it had without them.

use super::verdict::single_line;
use fastgate_exec::capabilities::Described;
use serde_json::Value;

/// The report's `limits` field, when its unit names a limit that did not hold as the kernel
/// would hold it.
pub(crate) fn field(limits: Option<&Described>) -> Option<Value> {
    limits.map(|limits| serde_json::to_value(limits).expect("the limits serialize"))
}

/// The lines a report's text gives just before its verdict: the `limits` line, then a note for
/// each target a memory limit acted on. Empty when the document has neither.
pub(crate) fn lines(doc: &Value) -> Vec<String> {
    let mut lines: Vec<String> = doc["limits"]["text"]
        .as_str()
        .map(single_line)
        .into_iter()
        .collect();
    for target in doc["targets"].as_array().into_iter().flatten() {
        if let (Some(name), Some(note)) = (target["name"].as_str(), target["memory_note"].as_str())
        {
            lines.push(format!(
                "note: {}: {}",
                single_line(name),
                single_line(note)
            ));
        }
    }
    lines
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests;
