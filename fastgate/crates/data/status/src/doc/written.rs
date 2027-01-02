//! What the kept commands wrote and what caching kept off the SSD, added up from their days.

use super::commands::{CommandRun, TargetDay};
use fastgate_base::written::{Bytes, Told, Written};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::collections::BTreeMap;

/// So many days back a document adds the bytes up, today included.
const DAYS: u32 = 7;

/// What the checks of one project, or of all, wrote on these days.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WrittenIn {
    /// `None` for every project together.
    pub project: Option<String>,
    /// The first and the last of the days, as days before today: 6 and 0 for the last seven days,
    /// and twice the same for one day.
    pub from_age: u32,
    pub to_age: u32,
    #[serde(flatten)]
    pub told: Told,
}

/// Daily usage of explicitly requested recipe folders, independent of Cargo metrics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecipeDay {
    pub age: u32,
    pub project: String,
    pub in_ram: u64,
    pub on_disk: u64,
    pub ram_bytes: u64,
    pub unknown: u64,
}

/// The Cargo builds of one project on one day that had one reason to keep out of RAM.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildDay {
    /// Days before today.
    pub age: u32,
    pub project: String,
    /// `None` for the builds whose files were in RAM.
    pub ram_skipped: Option<String>,
    pub builds: u64,
}

impl TargetDay {
    /// Its bytes, to add up with others.
    pub fn written(&self) -> Written {
        let of = |known, missing, of| Bytes { known, missing, of };
        Written {
            ssd: of(self.write_bytes, self.write_unknown, self.runs),
            ram: of(self.ram_bytes, self.ram_unknown, self.runs),
            reused: of(self.saved_bytes, self.saved_bytes_unknown, self.reused),
        }
    }
}

impl CommandRun {
    /// The bytes of its checks. One that never started wrote nothing and is not counted.
    pub fn written(&self) -> Written {
        let mut all = Written::default();
        for target in self.targets.iter().filter(|t| t.wall_ms > 0) {
            all.add_run(target.writes.read().map(|w| w.bytes), target.ram_bytes);
        }
        for pass in &self.reused {
            all.add_reused(pass.saved_bytes);
        }
        all
    }
}

/// The bytes of all projects and of each one, over the last [`DAYS`] days and on each of them that
/// had a check.
pub(crate) fn added_up(targets: &[TargetDay]) -> Vec<WrittenIn> {
    let mut sums: BTreeMap<(Option<&str>, Reverse<u32>, u32), Written> = BTreeMap::new();
    for day in targets.iter().filter(|day| day.age < DAYS) {
        let bytes = day.written();
        for project in [None, Some(day.project.as_str())] {
            for (from, to) in [(DAYS - 1, 0), (day.age, day.age)] {
                let sum = sums.entry((project, Reverse(from), to)).or_default();
                sum.add(&bytes);
            }
        }
    }
    sums.into_iter()
        .map(|((project, Reverse(from_age), to_age), bytes)| WrittenIn {
            project: project.map(str::to_owned),
            from_age,
            to_age,
            told: bytes.told(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Commands, Part, Status};

    fn fixture() -> Commands {
        let text = include_str!("../../tests/fixtures/status.json");
        let doc: Status = serde_json::from_str(text).expect("a status document");
        match &doc.commands {
            Part::Read(commands) => (**commands).clone(),
            other => panic!("the fixture has commands: {other:?}"),
        }
    }

    /// The day before today has one check whose bytes nobody measured.
    #[test]
    fn a_documents_sums_are_those_of_its_days_and_say_what_they_lack() {
        let doc = fixture();
        assert_eq!(added_up(&doc.targets), doc.written);
        let day = doc.written.iter().find(|sum| sum.from_age == 1);
        let day = &day.expect("a sum of the day").told;
        assert_eq!((day.ssd_bytes, day.unknown.ssd), (Some(8_600_000_000), 1));
        // A day further back is in no sum.
        let mut old = doc.targets;
        old.iter_mut().for_each(|day| day.age = DAYS);
        assert_eq!(added_up(&old), []);
    }

    #[test]
    fn a_run_adds_up_its_checks_and_its_reused_passes() {
        let doc = fixture();
        let run = doc.runs.iter().find(|run| !run.reused.is_empty());
        let all = run.expect("a run that reused a pass").written();
        let of = |known, missing, of| Bytes { known, missing, of };
        assert_eq!(all.ssd, of(9_600_000_000, 2, 3));
        assert_eq!(all.ram, of(0, 1, 3));
        assert_eq!(all.reused, of(3_000_000_000, 1, 2));
    }
}
