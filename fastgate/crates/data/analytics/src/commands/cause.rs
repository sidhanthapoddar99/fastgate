//! A failure's cause, and the key that is equal for equal causes.

mod steady;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use steady::steady;

/// Why a case failed: its first lines and its place, as the report shows them, already masked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cause {
    pub target: String,
    /// `file:line:column`.
    pub location: Option<String>,
    pub lines: Vec<String>,
}

/// Equal for two failures of one target with one cause, in any checkout: `root` is the one the
/// failure happened in. The file counts and the line in it does not, because an edit above a test
/// moves it. The text counts without what differs in every run.
pub fn cause_key(cause: &Cause, root: &str) -> String {
    let file = steady(cause.location.as_deref().map_or("", file_of), root);
    let text: Vec<String> = cause.lines.iter().map(|line| steady(line, root)).collect();
    let mut digest = Sha256::new();
    // The length of each field keeps two different splits of one text apart.
    for field in [cause.target.as_str(), &file, &text.join("\n")] {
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
        assert_eq!(cause_key(&a, ""), cause_key(&b, ""));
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
            assert_ne!(cause_key(&a, ""), cause_key(&other, ""));
        }
    }

    /// The failures of one project in two checkouts, as fastgate reported them on a real machine:
    /// cargo, pytest, vitest, and builds that rustc and Go refused. The second checkout's tests sit
    /// some lines lower.
    const REAL: &str = include_str!("../../tests/fixtures/causes.json");

    #[derive(Deserialize)]
    struct Checkout {
        root: String,
        failures: Vec<Real>,
    }

    #[derive(Deserialize)]
    struct Real {
        tool: String,
        case: String,
        location: Option<String>,
        lines: Vec<String>,
    }

    #[test]
    fn real_failures_keep_their_key_in_another_checkout_and_never_share_one() {
        let checkouts: Vec<Checkout> = serde_json::from_str(REAL).expect("test data");
        let keyed = |checkout: &Checkout| -> Vec<(String, String)> {
            let failures = checkout.failures.iter().map(|real| {
                let cause = Cause {
                    target: real.tool.clone(),
                    location: real.location.clone(),
                    lines: real.lines.clone(),
                };
                let name = format!("{} {}", real.tool, real.case);
                (name, cause_key(&cause, &checkout.root))
            });
            failures.collect()
        };
        let [first, second] = checkouts.as_slice() else {
            panic!("two checkouts");
        };
        let first = keyed(first);
        for (a, b) in first.iter().zip(&keyed(second)) {
            assert_eq!(a, b);
        }
        let mut met = std::collections::BTreeMap::new();
        for (name, key) in &first {
            if let Some(other) = met.insert(key, name) {
                panic!("`{other}` and `{name}` are two causes with one key");
            }
        }
    }
}
