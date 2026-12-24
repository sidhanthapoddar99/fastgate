//! Shared process admission, output monitoring and retirement.

use std::time::Duration;

pub mod capture;
pub mod drain;
pub mod guard;
pub mod left;
pub mod native_case;
pub mod owned;
pub mod placing;
pub mod room;
pub mod writes;
mod writes_usage;

/// How long a target's processes may keep running after their leader exits or after a polite stop
/// asks them to end, before they are killed.
pub const RETIREMENT_GRACE: Duration = Duration::from_secs(10);

/// What each level of a run gives the one below it past [`RETIREMENT_GRACE`], so that one can send its
/// own hard kill and prove the retirement before the level above it does.
const LEVEL_MARGIN: Duration = Duration::from_secs(2);

/// The active retirement and polite-stop grace. Only a test build has another one, under
/// `FG_TEST_RUNTIME`: half a second with `FG_TEST_SHORT_RETIREMENT=1`, and with
/// `FG_TEST_LONG_RETIREMENT=1` one that no test reaches.
pub fn retirement_grace() -> Duration {
    #[cfg(feature = "test-retirement")]
    if std::env::var_os("FG_TEST_RUNTIME").is_some() {
        let set = |name| std::env::var_os(name).is_some_and(|value| value == "1");
        if set("FG_TEST_SHORT_RETIREMENT") {
            return Duration::from_millis(500);
        }
        if set("FG_TEST_LONG_RETIREMENT") {
            return Duration::from_secs(600);
        }
    }
    RETIREMENT_GRACE
}

/// How long a stop waits for what it asked to end, when at most `levels` of fastgate pass it on to a
/// target: a launcher has a coordinator and a worker below it, and a worker has none.
pub fn stop_grace(levels: u32) -> Duration {
    retirement_grace() + LEVEL_MARGIN * levels
}

/// How a process tree ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Retire {
    Clean,
    Killed,
    Unknown,
}
