//! A run's ID: one safe file name, unique on the machine, that every crate names a run by.

use fastgate_diag::{Diagnostic, codes::queue as code};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::sync::atomic::{AtomicU32, Ordering};

/// One run's ID, unique on the machine.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct RunId(String);

pub const MAX_ID_LEN: usize = 64;

/// Whether a run or project ID is one safe folder name.
pub fn valid_id(id: &str) -> bool {
    (1..=MAX_ID_LEN).contains(&id.len())
        && id.as_bytes()[0].is_ascii_alphanumeric()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

impl RunId {
    /// The ID a caller names, such as the runner's own run ID. It must already be a safe name.
    pub fn new(id: &str) -> fastgate_diag::Result<Self> {
        if valid_id(id) {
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
            crate::time::now_ms(),
            std::process::id()
        ))
    }

    /// When the run that a file called `name` belongs to was made, in milliseconds since the Unix
    /// epoch. `None` when the name does not say it, as with one that a caller chose. A command names
    /// its run by the time in decimal digits, and [`Self::generate`] writes it in hex.
    pub fn made_ms(name: &str) -> Option<u64> {
        let (time, _) = name.split_once('-')?;
        // The lengths tell the two apart: hex keeps 11 digits until 2527, and decimal 13 until 2286.
        let radix = match time.len() {
            11 => 16,
            13 => 10,
            _ => return None,
        };
        u64::from_str_radix(time, radix).ok()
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
    fn a_name_says_when_its_run_was_made() {
        let before = crate::time::now_ms();
        let made = RunId::made_ms(&format!("{}.json", RunId::generate())).expect("a time");
        assert!((before..=crate::time::now_ms()).contains(&made));
        assert_eq!(
            RunId::made_ms("1797673345699-3776086.json"),
            Some(1_797_673_345_699)
        );
        for other in [
            "done.json",
            "19c8f0-3039-0",
            "zzzzzzzzzzz-1",
            ".new-1-2",
            "",
        ] {
            assert_eq!(RunId::made_ms(other), None, "{other}");
        }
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
