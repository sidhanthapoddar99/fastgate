//! When fastgate last looked for a newer release, and what it found.

use crate::record;
use fastgate_base::version::parse_semver;
use fastgate_store::Area;
use serde::{Deserialize, Serialize};
use std::path::Path;

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// The last look for a newer release, kept in fastgate's home.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checked {
    pub at_ms: u64,
    /// The newest release with a file for this system, when the look found one.
    pub newest: Option<String>,
}

impl Checked {
    /// `None` when there was no look yet, or its record does not read.
    pub fn read(home: &Path) -> Option<Self> {
        let read: Self = record::read(home, Area::Update)?;
        let reads = |version: &String| parse_semver(version).is_some();
        read.newest.as_ref().is_none_or(reads).then_some(read)
    }

    /// Only in a home that is set up.
    pub fn write(&self, home: &Path) -> fastgate_diag::Result<()> {
        record::write(home, Area::Update, self)
    }

    /// Whether a day has passed since the last look, or the clock went back.
    pub fn due(last: Option<&Self>, now_ms: u64) -> bool {
        last.is_none_or(|last| now_ms < last.at_ms || now_ms - last.at_ms >= DAY_MS)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fastgate_store::VERSION_FILE;

    #[test]
    fn a_record_reads_back_and_one_that_does_not_read_is_none() {
        let home = tempfile::tempdir().expect("a folder");
        let checked = Checked {
            at_ms: 7,
            newest: None,
        };
        checked.write(home.path()).expect("left alone");
        assert!(!Area::Update.path(home.path()).exists(), "not set up yet");
        std::fs::write(home.path().join(VERSION_FILE), "1 1\n").expect("write");
        assert_eq!(Checked::read(home.path()), None);
        for newest in [Some("0.3.2".to_owned()), None] {
            let checked = Checked { at_ms: 7, newest };
            checked.write(home.path()).expect("written");
            assert_eq!(Checked::read(home.path()), Some(checked));
        }
        for text in ["", "{", r#"{"at_ms": 1, "newest": "rm -rf"}"#] {
            std::fs::write(Area::Update.path(home.path()), text).expect("write");
            assert_eq!(Checked::read(home.path()), None, "{text}");
        }
    }

    #[test]
    fn a_look_is_due_once_a_day_and_when_the_clock_went_back() {
        let last = Checked {
            at_ms: 5 * DAY_MS,
            newest: None,
        };
        assert!(Checked::due(None, 0));
        assert!(!Checked::due(Some(&last), 5 * DAY_MS));
        assert!(!Checked::due(Some(&last), 6 * DAY_MS - 1));
        assert!(Checked::due(Some(&last), 6 * DAY_MS));
        assert!(Checked::due(Some(&last), 5 * DAY_MS - 1));
    }
}
