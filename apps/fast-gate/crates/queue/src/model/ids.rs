//! A run's ID: the name of its ticket and lease files in the queue, so it is one safe file name.

use fast_gate_diag::{Diagnostic, codes::queue as code};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};

/// One run's ID, unique on the machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RunId(String);

const MAX_LEN: usize = 64;

impl RunId {
    /// The ID a caller names, such as the runner's own run ID. It must already be a safe name.
    pub fn new(id: &str) -> fast_gate_diag::Result<Self> {
        let valid = (1..=MAX_LEN).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
            && id.as_bytes()[0].is_ascii_alphanumeric();
        if valid {
            Ok(Self(id.to_owned()))
        } else {
            Err(Box::new(Diagnostic::error(
                &code::BAD_RUN_ID,
                format!("`{id}` is not a valid run ID"),
            )))
        }
    }

    /// A new ID: the time in milliseconds and this process's ID, in hex, and a counter, so two
    /// runs on one machine never share one.
    pub fn generate() -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        Self(format!(
            "{:x}-{:x}-{n}",
            crate::model::now_ms(),
            std::process::id()
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for RunId {
    type Error = String;

    fn try_from(s: String) -> Result<Self, String> {
        Self::new(&s).map_err(|d| d.cause.clone())
    }
}

impl From<RunId> for String {
    fn from(id: RunId) -> String {
        id.0
    }
}

impl fmt::Display for RunId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ids_are_valid_and_differ() {
        let a = RunId::generate();
        let b = RunId::generate();
        assert_ne!(a, b);
        assert!(RunId::new(a.as_str()).is_ok());
    }

    #[test]
    fn an_unsafe_name_is_refused() {
        for bad in ["", ".hidden", "-x", "a/b", "a b", &"x".repeat(65)] {
            let d = RunId::new(bad).expect_err(bad);
            assert_eq!(d.code.id, code::BAD_RUN_ID.id);
        }
        assert!(RunId::new("19c8f0-3039-0").is_ok());
    }
}
