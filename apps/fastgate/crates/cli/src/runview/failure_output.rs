//! The redacted, uncollapsed case text for the saved report and run log.

use fastgate_run::CaseStatus;
use fastgate_run::session::TargetReport;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt::Write as _;

/// Space for encoded case rows within the worker's larger report limit.
const LIMIT: usize = 256 * 1024;
// Object fields, brackets and a decimal byte count.
const DOCUMENT_OVERHEAD: usize = 64;

#[derive(Deserialize, Serialize)]
struct Case {
    target: String,
    case: String,
    text: String,
}

#[derive(Default, Deserialize, Serialize)]
pub struct Details {
    cases: Vec<Case>,
    bytes_dropped: usize,
    #[serde(skip)]
    used: usize,
}

impl Details {
    pub fn of(targets: &[TargetReport]) -> Self {
        let mut details = Self::default();
        for target in targets {
            for case in target
                .cases
                .iter()
                .filter(|case| case.status != CaseStatus::Passed)
            {
                let result = &case.result;
                let message = result.message.as_deref().unwrap_or_default();
                let text = if message.is_empty() || result.output.is_empty() {
                    [message, &result.output].concat()
                } else {
                    format!("{message}\n{}", result.output)
                };
                details.push(target.name.clone(), result.id.0.clone(), &text);
            }
        }
        details
    }

    pub fn merge(&mut self, doc: &Value) {
        let Some(details) = read(doc) else { return };
        self.bytes_dropped = self.bytes_dropped.saturating_add(details.bytes_dropped);
        for case in details.cases {
            self.push(case.target, case.case, &case.text);
        }
    }

    pub fn field(self) -> Option<Value> {
        if self.cases.is_empty() && self.bytes_dropped == 0 {
            return None;
        }
        Some(serde_json::to_value(self).expect("case output serializes"))
    }

    fn push(&mut self, target: String, case: String, text: &str) {
        if text.is_empty() {
            return;
        }
        let mut row = Case {
            target,
            case,
            text: String::new(),
        };
        let overhead = serde_json::to_vec(&row)
            .expect("case output serializes")
            .len()
            + 1;
        let room = (LIMIT - DOCUMENT_OVERHEAD).saturating_sub(self.used.saturating_add(overhead));
        let (kept, encoded) = prefix(text, room);
        self.bytes_dropped = self.bytes_dropped.saturating_add(text.len() - kept);
        if kept > 0 {
            row.text = text[..kept].to_owned();
            self.cases.push(row);
            self.used += overhead + encoded;
        }
    }
}

fn read(doc: &Value) -> Option<Details> {
    serde_json::from_value(doc.get("failure_output")?.clone()).ok()
}

/// Make room for the verdict and its evidence. Keep the exact count and the target logs.
pub fn omit(doc: &mut Value) -> usize {
    let Some(mut details) = read(doc).filter(|details| !details.cases.is_empty()) else {
        return 0;
    };
    let size = |value: &Value| {
        serde_json::to_vec(value)
            .expect("case output serializes")
            .len()
    };
    let old = size(&doc["failure_output"]);
    for case in details.cases.drain(..) {
        details.bytes_dropped = details.bytes_dropped.saturating_add(case.text.len());
    }
    let marker = details.field().expect("omitted text has a byte count");
    let freed = old.saturating_sub(size(&marker));
    if freed > 0 {
        doc["failure_output"] = marker;
    }
    freed
}

/// Count JSON string bytes before retaining a prefix, including escaped control characters.
fn prefix(text: &str, room: usize) -> (usize, usize) {
    let mut kept = 0;
    let mut encoded = 0;
    for ch in text.chars() {
        let size = match ch {
            '"' | '\\' | '\n' | '\r' | '\t' | '\x08' | '\x0c' => 2,
            '\0'..='\x1f' => 6,
            _ => ch.len_utf8(),
        };
        if encoded + size > room {
            break;
        }
        kept += ch.len_utf8();
        encoded += size;
    }
    (kept, encoded)
}

pub fn write_log(out: &mut String, doc: &Value) {
    let Some(details) = read(doc) else { return };
    for case in details.cases {
        let target = super::verdict::single_line(&case.target);
        let id = super::verdict::single_line(&case.case);
        let _ = writeln!(
            out,
            "---- {target} {id} (captured failure output) ----\n{}",
            case.text
        );
    }
    if details.bytes_dropped > 0 {
        let _ = writeln!(
            out,
            "[failure output limit: {} bytes dropped from this report. See the target logs.]",
            details.bytes_dropped
        );
        for target in doc["targets"].as_array().into_iter().flatten() {
            for part in target["parts"].as_array().into_iter().flatten() {
                if part["status"] != "passed"
                    && let Some(path) = part["log"].as_str()
                {
                    let _ = writeln!(out, "  part log: {}", super::verdict::single_line(path));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn failure_output_counts_bytes_omitted_when_merged() {
        let text = "é\n\0".repeat(LIMIT / 12);
        let leaf = || {
            let mut details = Details::default();
            details.push("target".into(), "failed".into(), &text);
            json!({"failure_output": details.field()})
        };
        let mut combined = Details::default();
        combined.merge(&leaf());
        combined.merge(&leaf());
        let kept = combined
            .cases
            .iter()
            .map(|case| case.text.len())
            .sum::<usize>();
        assert!(serde_json::to_vec(&combined).unwrap().len() <= LIMIT);
        assert_eq!(combined.bytes_dropped, 2 * text.len() - kept);
        let mut log = String::new();
        write_log(&mut log, &json!({"failure_output": combined.field()}));
        assert!(log.contains(&format!("{} bytes dropped", 2 * text.len() - kept)));
    }
}
