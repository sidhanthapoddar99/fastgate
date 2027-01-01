//! Tests that take much longer with this fastgate than with the one before it, on the same files.

use super::{Found, Kind};
use fastgate_analytics::commands::{Command, Proof, same_work};
use fastgate_analytics::timings::open_reader_within;
use fastgate_analyze::{OfFastgate, SlowerUpdate, slower_since_update};
use fastgate_base::format::duration;
use fastgate_store::Home;
use std::time::Duration;

/// A shorter run reads no history: what its tests could lose is not worth it, and its user waits for
/// it.
const LONG: Duration = Duration::from_secs(30);

/// How long it waits for a store that another program has locked.
const WAIT: Duration = Duration::from_millis(100);

/// The fault that the kept runs of this computer show of the finished `command`, whose tests worked
/// on what `proofs` say.
pub(crate) fn slower(command: &Command, proofs: &[Proof], home: &Home) -> Option<Found> {
    if command.whole <= LONG || command.exit != 0 {
        return None;
    }
    let reader = open_reader_within(home.root(), WAIT).ok()??;
    let earlier = same_work(&reader, command, proofs).ok()?;
    slower_since_update(command, &earlier).map(|slower| found(&command.command, &slower))
}

fn found(command: &str, SlowerUpdate { before, now }: &SlowerUpdate) -> Found {
    let time = |time: Duration| duration(u64::try_from(time.as_millis()).unwrap_or(u64::MAX));
    let title = format!(
        "The tests of a check took {} with fastgate {} and {} with {} on the same files",
        time(now.tests),
        now.fastgate,
        time(before.tests),
        before.fastgate
    );
    let side = |of: &OfFastgate| {
        format!(
            "the middle of {} runs with {} took {} on {:.1} threads",
            of.runs,
            of.fastgate,
            time(of.whole),
            of.threads
        )
    };
    let happened = format!(
        "{title}. Both are middle times of green runs of `{command}` on this computer, without the \
         build. Each ran the same checks in the same words and took the same ones from an earlier \
         pass, and their files, tools, settings and variables were the same. The queue saw no other \
         run and no busy program beside any of them. As a whole, {} and {}.",
        side(before),
        side(now)
    );
    Found {
        kind: Kind::SlowerWithUpdate,
        title,
        happened,
    }
}
