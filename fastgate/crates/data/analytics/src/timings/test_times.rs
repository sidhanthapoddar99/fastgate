//! Where the time of a target's tests went, as far as its runner says so.

use super::nanos;
use crate::commands::duration;
use crate::store::TEST_TIMES_SCHEMA;
use rusqlite::Row;
use serde::{Deserialize, Serialize};
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestTimes {
    /// The test that ended last, and how long it ran after every other one had ended. `None` where
    /// the runner says no starts, and for fewer than two tests.
    pub last: Option<(String, Duration)>,
    /// `None` where the runner does not tell setup from tests.
    pub setup: Option<Setup>,
}

/// Every time is added up over all tests, also over those that ran side by side.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Setup {
    pub setup: Duration,
    pub tests: Duration,
    /// What the most of the setup was, where the tool names it.
    pub most: Option<SetupPart>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetupPart {
    /// Such as "the fixture `database`".
    pub name: String,
    pub took: Duration,
    /// How often it was set up.
    pub times: u32,
}

/// The values of one row, in the order of [`columns`].
pub(super) type Values<'a> = (
    Option<&'a str>,
    [Option<i64>; 3],
    Option<&'a str>,
    [Option<i64>; 2],
);

impl TestTimes {
    pub(super) fn values(&self) -> Values<'_> {
        let last = self.last.as_ref();
        let setup = self.setup.as_ref();
        let most = setup.and_then(|setup| setup.most.as_ref());
        (
            last.map(|(case, _)| case.as_str()),
            [
                last.map(|(_, alone)| nanos(*alone)),
                setup.map(|s| nanos(s.setup)),
                setup.map(|s| nanos(s.tests)),
            ],
            most.map(|most| most.name.as_str()),
            [
                most.map(|most| nanos(most.took)),
                most.map(|most| i64::from(most.times)),
            ],
        )
    }

    /// What a query of [`columns`] says, whose first one is `at`.
    pub(super) fn read(row: &Row<'_>, at: usize) -> rusqlite::Result<Self> {
        let last: Option<String> = row.get(at)?;
        let name: Option<String> = row.get(at + 4)?;
        let times: Option<u32> = row.get(at + 6)?;
        let most = name.zip(duration(row, at + 5)?);
        let most = most.map(|(name, took)| SetupPart {
            name,
            took,
            times: times.unwrap_or_default(),
        });
        let setup = duration(row, at + 2)?.zip(duration(row, at + 3)?);
        Ok(Self {
            last: last.zip(duration(row, at + 1)?),
            setup: setup.map(|(setup, tests)| Setup { setup, tests, most }),
        })
    }
}

/// The columns of `target_run t` that hold it, in a store of this schema.
pub(super) fn columns(schema: u32) -> &'static str {
    if schema >= TEST_TIMES_SCHEMA {
        "t.last_case, t.last_alone_ns, t.setup_ns, t.setup_tests_ns, t.setup_most,
         t.setup_most_ns, t.setup_most_times"
    } else {
        "NULL, NULL, NULL, NULL, NULL, NULL, NULL"
    }
}
