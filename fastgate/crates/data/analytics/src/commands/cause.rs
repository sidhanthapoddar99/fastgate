//! A failure's cause, and the key that is equal for equal causes.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Why a case failed: its first lines and its place, as the report shows them, already masked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cause {
    pub target: String,
    /// `file:line:column`.
    pub location: Option<String>,
    pub lines: Vec<String>,
}

/// Equal for two failures of one target with one cause. The line and column are left out, because
/// an edit above a test moves them, and so is what differs in every run: addresses, times, and
/// numbers long enough to be a port or a process ID. A short number stays, because `409` and `500`
/// are two causes.
pub fn cause_key(cause: &Cause) -> String {
    let file = cause.location.as_deref().map_or("", file_of);
    let text: Vec<String> = cause.lines.iter().map(|line| steady(line)).collect();
    let mut digest = Sha256::new();
    // The length of each field keeps two different splits of one text apart.
    for field in [cause.target.as_str(), file, &text.join("\n")] {
        digest.update(field.len().to_le_bytes());
        digest.update(field);
    }
    fastgate_base::hex::encode(&digest.finalize()[..16])
}

/// `location` without its line and column.
fn file_of(location: &str) -> &str {
    let mut file = location;
    for _ in 0..2 {
        match file.rsplit_once(':') {
            Some((rest, n)) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => {
                file = rest;
            }
            _ => break,
        }
    }
    file
}

/// The fewest digits that read as a port, a process ID or a time, not as a value a test checks.
const VARYING_DIGITS: usize = 4;

/// `line` with `#` for each number that differs between runs.
fn steady(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find(|c: char| c.is_ascii_digit()) {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        let (number, after) = number(rest);
        let varies = number.starts_with("0x")
            || number.bytes().filter(u8::is_ascii_digit).count() >= VARYING_DIGITS
            || is_time(after);
        out.push_str(if varies { "#" } else { number });
        rest = after;
    }
    out.push_str(rest);
    out
}

/// The number `text` starts with, hexadecimal after `0x` or decimal with one fraction, and the rest.
fn number(text: &str) -> (&str, &str) {
    let digits = |s: &str, hex: bool| {
        s.find(|c: char| !(c.is_ascii_digit() || (hex && c.is_ascii_hexdigit())))
            .unwrap_or(s.len())
    };
    if let Some(hex) = text.strip_prefix("0x") {
        let end = digits(hex, true);
        if end > 0 {
            return text.split_at(2 + end);
        }
    }
    let whole = digits(text, false);
    let end = match text[whole..].strip_prefix('.').map(|f| digits(f, false)) {
        Some(fraction) if fraction > 0 => whole + 1 + fraction,
        _ => whole,
    };
    text.split_at(end)
}

/// Whether a number followed by `after` is a measured time, such as `1.24s`.
fn is_time(after: &str) -> bool {
    ["ms", "µs", "us", "ns", "s"].iter().any(|unit| {
        after
            .strip_prefix(unit)
            .is_some_and(|next| !next.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cause(location: &str, line: &str) -> Cause {
        Cause {
            target: "api".into(),
            location: Some(location.into()),
            lines: vec![line.into()],
        }
    }

    #[test]
    fn a_moved_test_and_a_new_port_are_the_same_cause() {
        let a = cause(
            "src/a.rs:118:9",
            "no bind to 127.0.0.1:4100 at 0x7ffe01 in 1.24s",
        );
        let b = cause(
            "src/a.rs:121:9",
            "no bind to 127.0.0.1:5217 at 0x55aa in 0.9s",
        );
        assert_eq!(cause_key(&a), cause_key(&b));
    }

    #[test]
    fn another_file_target_or_text_is_another_cause() {
        let a = cause("src/a.rs:1:1", "got 409");
        let target = Cause {
            target: "web".into(),
            ..a.clone()
        };
        let others = [
            cause("src/b.rs:1:1", "got 409"),
            cause("src/a.rs:1:1", "got 500"),
            target,
        ];
        for other in others {
            assert_ne!(cause_key(&a), cause_key(&other));
        }
    }
}
