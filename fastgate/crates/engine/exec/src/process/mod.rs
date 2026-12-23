//! Shared process admission, output monitoring and retirement.

use std::time::Duration;

pub mod capture;
pub mod drain;
pub mod guard;
pub mod left;
pub mod native_case;
pub mod owned;
pub mod room;
pub mod writes;
mod writes_usage;

/// How long a target's processes may keep running after their leader exits or after a polite stop
/// asks them to end, before they are killed.
pub const RETIREMENT_GRACE: Duration = Duration::from_secs(10);

/// Extra margin a coordinator gives a stopped worker past [`RETIREMENT_GRACE`] so the worker can
/// send its own hard kill and prove retirement before the coordinator escalates.
pub(crate) const COORDINATOR_STOP_MARGIN: Duration = Duration::from_secs(2);

#[cfg(feature = "test-retirement")]
const FIXTURE_GRACE: Duration = Duration::from_millis(500);

/// The active retirement and polite-stop grace; shortened only in test builds with
/// `FG_TEST_SHORT_RETIREMENT=1` under `FG_TEST_RUNTIME`.
pub fn retirement_grace() -> Duration {
    #[cfg(feature = "test-retirement")]
    if std::env::var_os("FG_TEST_RUNTIME").is_some()
        && std::env::var_os("FG_TEST_SHORT_RETIREMENT").is_some_and(|value| value == "1")
    {
        return FIXTURE_GRACE;
    }
    RETIREMENT_GRACE
}

/// How a process tree ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retire {
    Clean,
    Killed,
    Unknown,
}
