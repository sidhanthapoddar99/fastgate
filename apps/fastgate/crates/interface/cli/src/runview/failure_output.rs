//! The redacted, uncollapsed case text for the saved report and run log.

use fastgate_run::CaseStatus;
use fastgate_run::session::TargetReport;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fmt::Write as _;

/// Space for encoded case rows within the worker's larger report limit.
const LIMIT: usize = 256 * 1024;
// The enclosing report fields, brackets and a decimal byte count.
const DOCUMENT_OVERHEAD: usize = 128;
// The root, failure_output object and cases array each indent the row by two spaces.
const CASE_INDENT: usize = 6;

#[derive(Deserialize, Serialize)]
struct Case {
    target: String,
    case: String,
    text: String,
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Details {
    cases: Vec<Case>,
    bytes_dropped: usize,
    #[serde(skip)]
    used: usize,
}

impl Details {
    pub(crate) fn of(targets: &[TargetReport]) -> Self {
        let mut details = Self::default();
        for target in targets {
            for case in target
                .cases
                .iter()
                .filter(|case| case.status != CaseStatus::Passed)
            {
                let result = &case.result;
                details.add_dropped(result.output_bytes_dropped);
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

    #[cfg(any(test, target_os = "linux"))]
    pub(crate) fn merge(&mut self, doc: &Value) {
        let Some(details) = read(doc) else { return };
        self.add_dropped(details.bytes_dropped);
        for case in details.cases {
            self.push(case.target, case.case, &case.text);
        }
    }

    fn add_dropped(&mut self, bytes: usize) {
        self.bytes_dropped = self.bytes_dropped.saturating_add(bytes);
    }

    pub(crate) fn field(self) -> Option<Value> {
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
        let empty_row = serde_json::to_vec_pretty(&row).expect("case output serializes");
        let lines = empty_row.split(|&byte| byte == b'\n').count();
        let overhead = empty_row.len() + CASE_INDENT * lines + 2;
        let room = (LIMIT - DOCUMENT_OVERHEAD).saturating_sub(self.used.saturating_add(overhead));
        let (kept, encoded) = prefix(text, room);
        self.add_dropped(text.len() - kept);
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
pub(crate) fn omit(doc: &mut Value) -> usize {
    let Some(mut details) = read(doc).filter(|details| !details.cases.is_empty()) else {
        return 0;
    };
    let size = |value: &Value| {
        serde_json::to_vec(value)
            .expect("case output serializes")
            .len()
    };
    let old = size(&doc["failure_output"]);
    for case in std::mem::take(&mut details.cases) {
        details.add_dropped(case.text.len());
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

pub(crate) fn write_log(out: &mut String, doc: &Value) {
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
            "[failure output limits: {} bytes dropped during capture or reporting. See the target logs.]",
            details.bytes_dropped
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn failure_output_counts_bytes_omitted_when_merged() {
        let text = "é\n\0".repeat(LIMIT / 12);
        let capture_dropped = 19;
        let leaf = || {
            let mut details = Details::default();
            details.add_dropped(capture_dropped);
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
        let total = 2 * (text.len() + capture_dropped);
        assert_eq!(combined.bytes_dropped, total - kept);
        let mut report = json!({"failure_output": combined.field()});
        assert!(serde_json::to_vec_pretty(&report).unwrap().len() <= LIMIT);
        let mut log = String::new();
        write_log(&mut log, &report);
        assert!(log.contains(&format!("{} bytes dropped", total - kept)));
        assert!(omit(&mut report) > 0);
        assert_eq!(report["failure_output"]["bytes_dropped"], total);
        assert_eq!(report["failure_output"]["cases"], json!([]));
    }
}
